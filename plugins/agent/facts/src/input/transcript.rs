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

use super::{QuoteNote, QuoteRef, SessionQuoteSource, references::escape_xml_json};
use crate::history::HistoryRowAddress;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const MAX_ITEMS: usize = 16;
const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ForwardedTranscript {
    pub id: Uuid,
    pub source: SessionQuoteSource,
    #[schemars(length(min = 1))]
    pub items: Vec<ForwardedMessage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ForwardedRole {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ForwardedMessage {
    pub role: ForwardedRole,
    pub through: u64,
    pub position: HistoryRowAddress,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_message_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_turn_id: Option<String>,
    pub total_bytes: u64,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub annotations: Vec<ForwardedAnnotation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ForwardedAnnotation {
    pub id: Uuid,
    pub start: u64,
    pub end: u64,
    pub excerpt: String,
    pub comment: QuoteNote,
}

pub fn validate_quotes(quotes: &[QuoteRef]) -> Result<(), &'static str> {
    if quotes.len() > MAX_ITEMS {
        return Err("too many quotes");
    }
    let mut messages = 0;
    let mut body_bytes = 0;
    let mut retained_bytes = 0;
    for (index, quote) in quotes.iter().enumerate() {
        if quote.text.trim().is_empty() {
            return Err("invalid draft quotes");
        }
        let Some(card) = &quote.transcript else {
            continue;
        };
        messages += card.items.len();
        if messages > MAX_ITEMS
            || card.items.is_empty()
            || quote.source.is_some()
            || quote.source_message_id.is_some()
            || quote.source_turn_id.is_some()
            || card.source.session_id.trim().is_empty()
            || card.source.session_name.trim().is_empty()
            || card.id.is_nil()
            || quotes[..index]
                .iter()
                .any(|q| q.transcript.as_ref().is_some_and(|t| t.id == card.id))
        {
            return Err("invalid forwarded transcript");
        }
        retained_bytes += card.text_bytes()
            + quote.text.len()
            + quote.label.as_ref().map_or(0, String::len)
            + quote.note.as_ref().map_or(0, |n| n.as_str().len());
        if retained_bytes > 2 * MAX_BODY_BYTES {
            return Err("forwarded transcript exceeds the input limit");
        }
        let mut truncated = false;
        for item in &card.items {
            body_bytes += item.text.len();
            if body_bytes > MAX_BODY_BYTES
                || item.text.trim().is_empty()
                || !(1..=MAX_SAFE_INTEGER).contains(&item.through)
                || !(item.text.len() as u64..=MAX_SAFE_INTEGER).contains(&item.total_bytes)
            {
                return Err("invalid forwarded message");
            }
            item.position.validate()?;
            truncated |= item.text.len() as u64 != item.total_bytes;
            let mut ids = std::collections::BTreeSet::new();
            for note in &item.annotations {
                if note.id.is_nil()
                    || !ids.insert(note.id)
                    || note.start >= note.end
                    || note.end > item.total_bytes
                    || note.end - note.start != note.excerpt.len() as u64
                {
                    return Err("invalid forwarded annotation");
                }
                if note.start < item.text.len() as u64 {
                    let end = note.end.min(item.text.len() as u64) as usize;
                    let Some(prefix) = item.text.get(note.start as usize..end) else {
                        return Err("invalid annotation boundary");
                    };
                    if !note.excerpt.starts_with(prefix) {
                        return Err("annotation does not match the forwarded message");
                    }
                }
            }
        }
        if truncated != card.source.truncated {
            return Err("invalid transcript truncation");
        }
    }
    Ok(())
}

impl ForwardedTranscript {
    pub(super) fn text_bytes(&self) -> usize {
        let mut bytes = self.source.session_id.len() + self.source.session_name.len() + 36;
        for item in &self.items {
            bytes += item.text.len()
                + item.source_message_id.as_ref().map_or(0, String::len)
                + item.source_turn_id.as_ref().map_or(0, String::len)
                + item.position.path().len() * 36;
            for note in &item.annotations {
                bytes += 36 + note.excerpt.len() + note.comment.as_str().len();
            }
        }
        bytes
    }

    pub(super) fn render(
        &self,
        output: &mut String,
        note: Option<&QuoteNote>,
    ) -> Result<(), String> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Item<'a> {
            role: &'a ForwardedRole,
            text: &'a str,
            total_bytes: u64,
            #[serde(rename = "SessionRead", skip_serializing_if = "Option::is_none")]
            session_read: Option<serde_json::Value>,
            #[serde(skip_serializing_if = "<[ForwardedAnnotation]>::is_empty")]
            annotations: &'a [ForwardedAnnotation],
        }
        output.push_str("<forwarded_transcript>\n");
        let header = serde_json::to_string(&self.source).map_err(|e| e.to_string())?;
        escape_xml_json(&header, output);
        for item in &self.items {
            let session_read = (item.text.len() as u64 != item.total_bytes).then(|| {
                serde_json::json!({
                    "sessionId": self.source.session_id,
                    "view": "source",
                    "row": {"through":item.through,"position":item.position,"field":"body"},
                })
            });
            let json = serde_json::to_string(&Item {
                role: &item.role,
                text: &item.text,
                total_bytes: item.total_bytes,
                session_read,
                annotations: &item.annotations,
            })
            .map_err(|e| e.to_string())?;
            output.push_str("\n<item>");
            escape_xml_json(&json, output);
            output.push_str("</item>");
        }
        if let Some(note) = note {
            output.push_str("\n<user_comment>");
            super::references::append_escaped_quote(output, note.as_str(), false);
            output.push_str("</user_comment>");
        }
        output.push_str("\n</forwarded_transcript>");
        Ok(())
    }
}
