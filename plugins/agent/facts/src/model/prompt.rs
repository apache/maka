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

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Provider input, derived from canonical facts. These types are not stored
/// history and cannot authorize effects or artifact reads.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "lowercase", deny_unknown_fields)]
pub enum Message {
    System {
        content: String,
        #[serde(rename = "providerOptions", skip_serializing_if = "Option::is_none")]
        provider_options: Option<Value>,
    },
    User {
        content: Vec<ContentPart>,
        #[serde(rename = "providerOptions", skip_serializing_if = "Option::is_none")]
        provider_options: Option<Value>,
    },
    Assistant {
        content: Vec<AssistantPart>,
        #[serde(rename = "providerOptions", skip_serializing_if = "Option::is_none")]
        provider_options: Option<Value>,
    },
    Tool {
        content: Vec<ToolResult>,
        #[serde(rename = "providerOptions", skip_serializing_if = "Option::is_none")]
        provider_options: Option<Value>,
    },
}

impl Message {
    pub fn user(text: impl Into<String>) -> Self {
        Self::User {
            content: vec![ContentPart::text(text)],
            provider_options: None,
        }
    }

    pub fn tool(id: impl Into<String>, name: impl Into<String>, output: ToolOutput) -> Self {
        Self::Tool {
            content: vec![ToolResult {
                kind: ResultKind::ToolResult,
                tool_call_id: id.into(),
                tool_name: name.into(),
                output,
                provider_options: None,
            }],
            provider_options: None,
        }
    }

    /// Supplemental output, distinct from a tool's required settled result.
    pub fn notification(id: impl Into<String>, text: impl Into<String>) -> Self {
        let mut message = Self::tool(id, "exec", ToolOutput::Text(text.into()));
        if let Self::Tool { content, .. } = &mut message {
            content[0].provider_options = Some(serde_json::json!({"maka":{"notification":true}}));
        }
        message
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum ContentPart {
    Text {
        text: String,
        #[serde(rename = "providerOptions", skip_serializing_if = "Option::is_none")]
        provider_options: Option<Value>,
    },
    File {
        data: FileData,
        #[serde(rename = "mediaType")]
        media_type: String,
        #[serde(rename = "providerOptions", skip_serializing_if = "Option::is_none")]
        provider_options: Option<Value>,
    },
}

impl ContentPart {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text {
            text: text.into(),
            provider_options: None,
        }
    }
}

#[derive(Clone)]
pub struct MediaByteSource {
    source: std::sync::Arc<dyn super::prompt_source::source::ByteSource>,
    digest: String,
    bytes: u64,
}

impl MediaByteSource {
    pub fn new(
        source: std::sync::Arc<dyn super::prompt_source::source::ByteSource>,
        digest: String,
        bytes: u64,
    ) -> Self {
        Self {
            source,
            digest,
            bytes,
        }
    }

    pub fn byte_source(&self) -> std::sync::Arc<dyn super::prompt_source::source::ByteSource> {
        self.source.clone()
    }

    pub fn digest(&self) -> &str {
        &self.digest
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    pub async fn read_all_bytes(&self) -> std::io::Result<Vec<u8>> {
        use super::prompt_source::source::{ChargedBuffer, SourceBudget};
        struct Unbounded;
        impl SourceBudget for Unbounded {
            fn allocate(
                &self,
                bytes: usize,
            ) -> std::pin::Pin<
                Box<dyn std::future::Future<Output = std::io::Result<ChargedBuffer>> + Send + '_>,
            > {
                Box::pin(async move { Ok(ChargedBuffer::new(vec![0u8; bytes], ())) })
            }
        }
        let budget: std::sync::Arc<dyn SourceBudget> = std::sync::Arc::new(Unbounded);
        let mut cursor = self.source.open(budget.clone());
        let mut out = Vec::with_capacity(usize::try_from(self.bytes).unwrap_or(0));
        loop {
            let chunk_size = 64 * 1024;
            let buf = budget.allocate(chunk_size).await?;
            let read = cursor.read_chunk(buf).await?;
            if read.bytes_read > 0 {
                out.extend_from_slice(&read.buffer.as_ref()[..read.bytes_read]);
            }
            if read.eof {
                break;
            }
        }
        Ok(out)
    }

    pub async fn read_base64(&self) -> std::io::Result<String> {
        use base64::Engine as _;
        let raw = self.read_all_bytes().await?;
        Ok(base64::engine::general_purpose::STANDARD.encode(raw))
    }
}

impl std::fmt::Debug for MediaByteSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaByteSource")
            .field("digest", &self.digest)
            .field("bytes", &self.bytes)
            .finish()
    }
}

impl PartialEq for MediaByteSource {
    fn eq(&self, other: &Self) -> bool {
        self.digest == other.digest && self.bytes == other.bytes
    }
}

impl Serialize for MediaByteSource {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut s = serializer.serialize_struct("MediaByteSource", 2)?;
        s.serialize_field("digest", &self.digest)?;
        s.serialize_field("bytes", &self.bytes)?;
        s.end()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "data",
    rename_all = "lowercase",
    deny_unknown_fields
)]
pub enum FileData {
    Data(String),
    #[serde(skip_deserializing)]
    Source(MediaByteSource),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum AssistantPart {
    CodexCompaction {
        item: Value,
    },
    Text {
        text: String,
        #[serde(rename = "providerOptions", skip_serializing_if = "Option::is_none")]
        provider_options: Option<Value>,
    },
    Reasoning {
        text: String,
        #[serde(rename = "providerOptions", skip_serializing_if = "Option::is_none")]
        provider_options: Option<Value>,
    },
    ToolCall {
        #[serde(rename = "toolCallId")]
        tool_call_id: String,
        #[serde(rename = "toolName")]
        tool_name: String,
        input: super::ToolInput,
        #[serde(rename = "providerExecuted", skip_serializing_if = "Option::is_none")]
        provider_executed: Option<bool>,
        #[serde(rename = "providerOptions", skip_serializing_if = "Option::is_none")]
        provider_options: Option<Value>,
    },
    ToolResult {
        #[serde(rename = "toolCallId")]
        tool_call_id: String,
        #[serde(rename = "toolName")]
        tool_name: String,
        output: ToolOutput,
        #[serde(rename = "providerOptions", skip_serializing_if = "Option::is_none")]
        provider_options: Option<Value>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolResult {
    #[serde(rename = "type")]
    kind: ResultKind,
    pub tool_call_id: String,
    pub tool_name: String,
    pub output: ToolOutput,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_options: Option<Value>,
}

impl ToolResult {
    pub fn is_notification(&self) -> bool {
        self.provider_options
            .as_ref()
            .is_some_and(|value| value["maka"]["notification"] == true)
    }
    pub fn is_custom(&self) -> bool {
        self.provider_options
            .as_ref()
            .is_some_and(|value| value["openai"]["toolKind"] == "custom")
    }
}

/// JSON-only APIs require exactly one result per call. Supplemental tool
/// output is carried as a labelled observation, never a second settlement.
pub fn notification_fallback(
    messages: Vec<Message>,
    language: crate::language::Language,
) -> Vec<Message> {
    messages
        .into_iter()
        .flat_map(|message| {
            let Message::Tool {
                content,
                provider_options,
            } = message
            else {
                return vec![message];
            };
            if !content.iter().any(ToolResult::is_notification) {
                return vec![Message::Tool {
                    content,
                    provider_options,
                }];
            }
            let mut result = Vec::new();
            for part in content {
                if part.is_notification() {
                    let id = part.tool_call_id;
                    let header = crate::i18n::wire::tool_notification(language, &id);
                    let mut content = vec![ContentPart::text(header)];
                    match part.output {
                        ToolOutput::Text(text) => content.push(ContentPart::text(text)),
                        ToolOutput::Json(value) => {
                            content.push(ContentPart::text(value.to_string()))
                        }
                        ToolOutput::ErrorText(text) => {
                            let prefix = crate::i18n::wire::tool_error_prefix(language);
                            content.push(ContentPart::text(format!("{prefix}{text}")))
                        }
                        ToolOutput::ErrorJson(value) => {
                            let prefix = crate::i18n::wire::tool_error_prefix(language);
                            content.push(ContentPart::text(format!("{prefix}{value}")))
                        }
                        ToolOutput::Content(parts) => content.extend(parts),
                    }
                    result.push(Message::User {
                        content,
                        provider_options: None,
                    });
                } else {
                    result.push(Message::Tool {
                        content: vec![part],
                        provider_options: provider_options.clone(),
                    });
                }
            }
            result
        })
        .collect()
}

// A tool-role message cannot contain assistant text or a tool-call tag.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum ResultKind {
    #[serde(rename = "tool-result")]
    ToolResult,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "value",
    rename_all = "kebab-case",
    deny_unknown_fields
)]
pub enum ToolOutput {
    Text(String),
    Json(Value),
    ErrorText(String),
    ErrorJson(Value),
    Content(Vec<ContentPart>),
}

pub use super::prompt_source::{
    PreparedWire, Prompt, PromptCursor, PromptInstructions, PromptSource, WireChunk, WireCursor,
    WireFormat, WireGroup, WireMetadata, WireMetadataCursor, WirePosition, WireSource,
};
