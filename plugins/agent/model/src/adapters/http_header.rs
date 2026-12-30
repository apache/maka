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

//! Immutable HTTP envelope fields, shared by every fresh upload cursor.
use maka_capabilities::http::Bytes;
use maka_provider_protocol::json_stream::{JsonChunks, MemberBoundary};
use serde_json::Value;
use std::{ops::Range, sync::Arc};

#[derive(Clone)]
pub(super) struct Header {
    chunks: Arc<[Bytes]>,
    length: usize,
    usage: Option<Usage>,
    tool_choice: Option<Range<usize>>,
}
#[derive(Clone)]
struct Usage {
    field: Range<usize>,
    last: Range<usize>,
}
impl Header {
    pub async fn freeze(fields: Value) -> Self {
        let mut encoder = JsonChunks::new(fields);
        let (mut current, mut selected_usage, mut selected_tool_choice, mut last) =
            (None, None, None, 0..0);
        let mut chunks = Vec::new();
        let mut length = 0;
        while let Some(chunk) = encoder.next_with_member_boundaries(|boundary| match boundary {
            MemberBoundary::Start { key, offset } => {
                current = Some((key == "stream_options", key == "tool_choice", offset));
            }
            MemberBoundary::End { offset } => {
                let (usage, tool_choice, start) = current.take().expect("started header member");
                last = start..offset;
                if usage {
                    selected_usage = Some(last.clone());
                } else if tool_choice {
                    selected_tool_choice = Some(last.clone());
                }
            }
        }) {
            length += chunk.len();
            chunks.push(Bytes::from(chunk.into_boxed_slice()));
            tokio::task::coop::consume_budget().await;
        }
        Self {
            chunks: chunks.into(),
            length,
            usage: selected_usage.map(|field| Usage { field, last }),
            tool_choice: selected_tool_choice,
        }
    }
    pub fn has_stream_options(&self) -> bool {
        self.usage.is_some()
    }
    pub fn open(&self, key: ArrayKey) -> Prefix {
        Prefix {
            chunks: self.chunks.clone(),
            index: 0,
            suffix: Some(Bytes::from_static(match (key, self.length == 2) {
                (ArrayKey::Messages, true) => b"\"messages\":[",
                (ArrayKey::Messages, false) => b",\"messages\":[",
                (ArrayKey::System, true) => b"\"system\":[",
                (ArrayKey::System, false) => b",\"system\":[",
            })),
        }
    }
    pub async fn without_usage(&self) -> Self {
        let Some(usage) = &self.usage else {
            return self.clone();
        };
        // Match serde_json::Map::remove (swap_remove under preserve_order).
        let ranges = if usage.field == usage.last {
            let start = if usage.field.start == 1 {
                1
            } else {
                usage.field.start - 1
            };
            [0..start, usage.field.end..self.length, 0..0, 0..0]
        } else {
            [
                0..usage.field.start,
                usage.last.clone(),
                usage.field.end..usage.last.start - 1,
                usage.last.end..self.length,
            ]
        };
        let mut chunks = Vec::new();
        let mut length = 0;
        for range in ranges {
            let mut offset = 0;
            for chunk in self.chunks.iter() {
                let end = offset + chunk.len();
                let start = range.start.max(offset);
                let stop = range.end.min(end);
                if start < stop {
                    chunks.push(chunk.slice(start - offset..stop - offset));
                    length += stop - start;
                }
                offset = end;
                tokio::task::coop::consume_budget().await;
                if offset >= range.end {
                    break;
                }
            }
        }
        let tool_choice = self.tool_choice.as_ref().map(|tc| {
            if usage.field == usage.last {
                tc.clone()
            } else if *tc == usage.last {
                usage.field.start..(usage.field.start + tc.len())
            } else if tc.start > usage.field.start {
                let delta = usage.last.len() as isize - usage.field.len() as isize;
                ((tc.start as isize + delta) as usize)..((tc.end as isize + delta) as usize)
            } else {
                tc.clone()
            }
        });
        Self {
            chunks: chunks.into(),
            length,
            usage: None,
            tool_choice,
        }
    }
    pub async fn downgrade_tool_choice(&self, is_anthropic: bool) -> Self {
        let Some(tc) = &self.tool_choice else {
            return self.clone();
        };
        let replacement: Vec<u8> = if is_anthropic {
            let mut slice = Vec::with_capacity(tc.len());
            let mut offset = 0;
            for chunk in self.chunks.iter() {
                let end = offset + chunk.len();
                let start = tc.start.max(offset);
                let stop = tc.end.min(end);
                if start < stop {
                    slice.extend_from_slice(&chunk[start - offset..stop - offset]);
                }
                offset = end;
                if offset >= tc.end {
                    break;
                }
            }
            let needle = b"\"type\":\"any\"";
            let Some(pos) = slice.windows(needle.len()).position(|w| w == needle) else {
                return self.clone();
            };
            let mut out = Vec::with_capacity(slice.len() + 1);
            out.extend_from_slice(&slice[..pos]);
            out.extend_from_slice(b"\"type\":\"auto\"");
            out.extend_from_slice(&slice[pos + needle.len()..]);
            out
        } else {
            b"\"tool_choice\":\"auto\"".to_vec()
        };
        let new_len = replacement.len();
        let delta = new_len as isize - tc.len() as isize;
        let mut chunks = Vec::new();
        let mut length = 0;
        for range in [0..tc.start, tc.end..self.length] {
            if range.start == tc.end {
                length += replacement.len();
                chunks.push(Bytes::from(replacement.clone().into_boxed_slice()));
            }
            let mut offset = 0;
            for chunk in self.chunks.iter() {
                let end = offset + chunk.len();
                let start = range.start.max(offset);
                let stop = range.end.min(end);
                if start < stop {
                    chunks.push(chunk.slice(start - offset..stop - offset));
                    length += stop - start;
                }
                offset = end;
                tokio::task::coop::consume_budget().await;
                if offset >= range.end {
                    break;
                }
            }
        }
        let adjust = |r: &Range<usize>| -> Range<usize> {
            if *r == *tc {
                tc.start..(tc.start + new_len)
            } else if r.start >= tc.end {
                ((r.start as isize + delta) as usize)..((r.end as isize + delta) as usize)
            } else {
                r.clone()
            }
        };
        Self {
            chunks: chunks.into(),
            length,
            usage: self.usage.as_ref().map(|u| Usage {
                field: adjust(&u.field),
                last: adjust(&u.last),
            }),
            tool_choice: None,
        }
    }
}
#[derive(Clone, Copy)]
pub(super) enum ArrayKey {
    Messages,
    System,
}
pub(super) struct Prefix {
    chunks: Arc<[Bytes]>,
    index: usize,
    suffix: Option<Bytes>,
}
impl Iterator for Prefix {
    type Item = Bytes;
    fn next(&mut self) -> Option<Self::Item> {
        while let Some(chunk) = self.chunks.get(self.index) {
            self.index += 1;
            let chunk = if self.index == self.chunks.len() {
                chunk.slice(..chunk.len() - 1)
            } else {
                chunk.clone()
            };
            if !chunk.is_empty() {
                return Some(chunk);
            }
        }
        self.suffix.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn render(header: &Header) -> Value {
        let mut raw = Vec::new();
        for chunk in header.chunks.iter() {
            raw.extend_from_slice(chunk);
        }
        serde_json::from_slice(&raw).expect("valid header json")
    }

    #[tokio::test]
    async fn downgrade_tool_choice_and_without_usage_preserve_valid_json_in_either_order() {
        let base = json!({
            "model": "gpt-4.1",
            "tool_choice": "required",
            "stream": true,
            "stream_options": {"include_usage": true}
        });
        let header = Header::freeze(base.clone()).await;
        let downgraded_first = header.downgrade_tool_choice(false).await;
        assert_eq!(render(&downgraded_first)["tool_choice"], json!("auto"));
        assert!(render(&downgraded_first).get("stream_options").is_some());
        let both_a = downgraded_first.without_usage().await;
        assert_eq!(render(&both_a)["tool_choice"], json!("auto"));
        assert!(render(&both_a).get("stream_options").is_none());

        let usage_first = header.without_usage().await;
        assert_eq!(render(&usage_first)["tool_choice"], json!("required"));
        assert!(render(&usage_first).get("stream_options").is_none());
        let both_b = usage_first.downgrade_tool_choice(false).await;
        assert_eq!(render(&both_b)["tool_choice"], json!("auto"));
        assert!(render(&both_b).get("stream_options").is_none());

        let anthropic = Header::freeze(json!({
            "model": "claude-sonnet-4-5",
            "tool_choice": {"type": "any", "disable_parallel_tool_use": true},
            "stream": true
        }))
        .await;
        let anthropic_downgraded = anthropic.downgrade_tool_choice(true).await;
        assert_eq!(
            render(&anthropic_downgraded)["tool_choice"],
            json!({"type": "auto", "disable_parallel_tool_use": true})
        );
    }
}
