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

//! Accepted text sections share one decoded cursor and retain no part directory.
use super::{F, JsonSource, SourceBudget, SourceBytes, TextSource, recipe};
use crate::adapters::wire::source::FragmentSequence;
use bytes::Bytes;
use maka_agent_facts::model::prompt_source::source::{
    ByteCursor, ByteSource, ChargedBuffer, ReadSource, SourceRead,
    json::{self, ArrayCursor, ObjectCursor},
};
use maka_provider_protocol::json_stream::pull::{JsonEscape, Transform};
use std::{io, sync::Arc};
pub(super) fn content(
    text: TextSource,
    parts: JsonSource,
    allow_raw_text: bool,
    breakpoint_part: Option<usize>,
) -> io::Result<F> {
    let (layout, _) = std::alloc::Layout::new::<[usize; 2]>()
        .extend(std::alloc::Layout::new::<Content>())
        .map_err(io::Error::other)?;
    Ok(F::owned_raw(
        JsonSource::new(SourceBytes::Source(Arc::new(Content {
            text,
            parts,
            allow_raw_text,
            breakpoint_part,
        }))),
        layout.pad_to_align().size(),
    ))
}
struct Content {
    text: TextSource,
    parts: JsonSource,
    allow_raw_text: bool,
    breakpoint_part: Option<usize>,
}
impl ByteSource for Content {
    fn len(&self) -> Option<u64> {
        None
    }
    fn open(&self, budget: Arc<dyn SourceBudget>) -> Box<dyn ByteCursor> {
        Box::new(Cursor {
            shared_text: TextStream::new(recipe::text::cursor(self.text.clone(), budget.clone())),
            raw_text: None,
            allow_raw_text: self.allow_raw_text,
            breakpoint_part: self.breakpoint_part,
            section_index: 0,
            section_has_breakpoint: false,
            raw_mode: None,
            parts_source: Some(self.parts.clone()),
            parts: None,
            fields: None,
            fields_source: None,
            key: "text",
            first_section: true,
            first_field: true,
            injected: false,
            budget,
            phase: Phase::Section,
            active: Some(FragmentSequence::new(Arc::from([F::literal(b"[")]))),
            remaining: 0,
            escape: JsonEscape::new(),
            utf8_remaining: 0,
        })
    }
}
#[derive(Clone, Copy)]
enum Phase {
    Section,
    Fields,
    Text,
    Validate,
    Complete,
}
struct TextStream {
    cursor: Box<dyn ByteCursor>,
    input: Option<Bytes>,
    offset: usize,
    eof: bool,
}
impl TextStream {
    fn new(cursor: Box<dyn ByteCursor>) -> Self {
        Self {
            cursor,
            input: None,
            offset: 0,
            eof: false,
        }
    }
    async fn ready(&mut self, budget: &Arc<dyn SourceBudget>) -> io::Result<bool> {
        if self
            .input
            .as_ref()
            .is_some_and(|bytes| self.offset < bytes.len())
        {
            return Ok(true);
        }
        self.input = None;
        self.offset = 0;
        if self.eof {
            return Ok(false);
        }
        let mut buffer = budget.allocate(2048).await?;
        buffer.limit(2048);
        let read = self.cursor.read_chunk(buffer).await?;
        self.eof = read.eof;
        if read.bytes_read == 0 && !read.eof {
            return Err(invalid("text source made no progress"));
        }
        if read.bytes_read > 0 {
            self.input = Some(read.buffer.into_bytes(read.bytes_read));
            Ok(true)
        } else {
            Ok(false)
        }
    }
}
struct Cursor {
    shared_text: TextStream,
    raw_text: Option<TextStream>,
    allow_raw_text: bool,
    breakpoint_part: Option<usize>,
    section_index: usize,
    section_has_breakpoint: bool,
    raw_mode: Option<bool>,
    parts_source: Option<JsonSource>,
    parts: Option<ArrayCursor>,
    fields: Option<ObjectCursor>,
    fields_source: Option<JsonSource>,
    key: &'static str,
    first_section: bool,
    first_field: bool,
    injected: bool,
    budget: Arc<dyn SourceBudget>,
    phase: Phase,
    active: Option<FragmentSequence>,
    remaining: u64,
    escape: JsonEscape,
    utf8_remaining: u8,
}
fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
impl Cursor {
    fn fragments(&mut self, parts: Vec<F>) {
        self.active = Some(FragmentSequence::new(parts.into()));
    }
    async fn section(&mut self) -> io::Result<()> {
        if let Some(source) = self.parts_source.take() {
            self.parts = Some(ArrayCursor::open(source, self.budget.clone()).await?);
        }
        let Some(part) = self.parts.as_mut().expect("parts cursor").next().await? else {
            self.phase = Phase::Validate;
            return Ok(());
        };
        let current_index = self.section_index;
        self.section_index += 1;
        self.section_has_breakpoint = self.breakpoint_part == Some(current_index);
        let values = json::fields(
            &part.source,
            &["bytes", "key", "fields", "rawText"],
            self.budget.clone(),
        )
        .await?;
        let mut values = values.into_iter();
        let length = values
            .next()
            .flatten()
            .ok_or_else(|| invalid("accepted Responses length missing"))?;
        let key = values
            .next()
            .flatten()
            .ok_or_else(|| invalid("accepted Responses key missing"))?
            .text()?;
        let is_encrypted = if json::text_eq(&key, "text", self.budget.clone()).await? {
            self.key = "text";
            false
        } else if json::text_eq(&key, "refusal", self.budget.clone()).await? {
            self.key = "refusal";
            false
        } else if json::text_eq(&key, "encrypted_content", self.budget.clone()).await? {
            self.key = "encrypted_content";
            true
        } else {
            return Err(invalid("invalid accepted Responses content key"));
        };
        let fields = values
            .next()
            .flatten()
            .ok_or_else(|| invalid("accepted Responses content fields missing"))?;
        let raw_text = values.next().flatten();
        if is_encrypted {
            if !self.allow_raw_text || raw_text.is_some() {
                return Err(invalid(
                    "invalid accepted Responses encrypted content metadata",
                ));
            }
            if json::u64_value(&length.source, self.budget.clone()).await? != 0 {
                return Err(invalid(
                    "invalid accepted Responses encrypted content length",
                ));
            }
            let encrypted_values =
                json::fields(&fields.source, &["encrypted_content"], self.budget.clone()).await?;
            let Some(encrypted) = encrypted_values.into_iter().next().flatten() else {
                return Err(invalid("accepted Responses encrypted content missing"));
            };
            let _ = encrypted.text()?;
            let first = std::mem::replace(&mut self.first_section, false);
            let mut fragments = Vec::with_capacity(2);
            if !first {
                fragments.push(F::literal(b","));
            }
            fragments.push(F::Raw(fields.source));
            self.fragments(fragments);
            self.phase = Phase::Section;
            return Ok(());
        }
        match (self.raw_mode, raw_text) {
            (Some(false), Some(_)) | (Some(true), None) => {
                return Err(invalid(
                    "accepted Responses raw text metadata is incomplete",
                ));
            }
            (_, Some(raw)) => {
                if !self.allow_raw_text {
                    return Err(invalid("invalid accepted Responses raw text metadata"));
                }
                self.raw_mode = Some(true);
                self.raw_text = Some(TextStream::new(recipe::text::cursor(
                    raw.text()?,
                    self.budget.clone(),
                )));
            }
            (_, None) => {
                self.raw_mode = Some(false);
                self.raw_text = None;
            }
        }
        self.remaining = json::u64_value(&length.source, self.budget.clone()).await?;
        self.fields = Some(ObjectCursor::open(fields.source.clone(), self.budget.clone()).await?);
        self.fields_source = Some(fields.source);
        self.first_field = true;
        self.injected = false;
        self.escape = JsonEscape::new();
        let first = std::mem::replace(&mut self.first_section, false);
        self.fragments(vec![F::literal(if first { b"{" } else { b",{" })]);
        self.phase = Phase::Fields;
        Ok(())
    }
    async fn field(&mut self) -> io::Result<()> {
        loop {
            let mut fragments = Vec::with_capacity(6);
            let next = if self.section_has_breakpoint {
                self.fields
                    .as_mut()
                    .expect("field cursor")
                    .next_named_spans([self.key, "prompt_cache_breakpoint"].into_iter())
                    .await?
            } else {
                self.fields
                    .as_mut()
                    .expect("field cursor")
                    .next_named_spans([self.key].into_iter())
                    .await?
            };
            if let Some((field, selected)) = next {
                if selected == Some(1) {
                    continue;
                }
                let source = self.fields_source.as_ref().expect("section fields");
                let key = source.bytes().slice(field.key_range)?;
                let is_text = selected == Some(0);
                if !std::mem::replace(&mut self.first_field, false) {
                    fragments.push(F::literal(b","));
                }
                fragments.push(F::Raw(JsonSource::new(key)));
                fragments.push(F::literal(b":"));
                if is_text {
                    if self.injected {
                        return Err(invalid("duplicate accepted Responses text key"));
                    }
                    self.injected = true;
                    self.phase = Phase::Text;
                    fragments.push(F::literal(b"\""));
                } else {
                    fragments.push(F::Raw(JsonSource::new(
                        source.bytes().slice(field.value_range)?,
                    )));
                }
            } else if !self.injected {
                self.injected = true;
                if !std::mem::replace(&mut self.first_field, false) {
                    fragments.push(F::literal(b","));
                }
                fragments.push(F::literal(if self.key == "text" {
                    b"\"text\":\""
                } else {
                    b"\"refusal\":\""
                }));
                self.phase = Phase::Text;
            } else {
                self.fields = None;
                self.fields_source = None;
                self.phase = Phase::Section;
                if self.section_has_breakpoint {
                    if !std::mem::replace(&mut self.first_field, false) {
                        fragments.push(F::literal(b","));
                    }
                    fragments.push(F::literal(
                        b"\"prompt_cache_breakpoint\":{\"mode\":\"explicit\"}",
                    ));
                }
                fragments.push(F::literal(b"}"));
            }
            self.fragments(fragments);
            return Ok(());
        }
    }
    fn boundary(&self) -> io::Result<()> {
        if self.utf8_remaining == 0 {
            Ok(())
        } else {
            Err(invalid("accepted Responses text boundary splits UTF-8"))
        }
    }
    fn utf8(&mut self, bytes: &[u8]) -> io::Result<()> {
        for byte in bytes {
            if self.utf8_remaining > 0 {
                if byte & 0xc0 != 0x80 {
                    return Err(invalid("invalid source UTF-8"));
                }
                self.utf8_remaining -= 1;
            } else {
                self.utf8_remaining = match byte {
                    0..=0x7f => 0,
                    0xc2..=0xdf => 1,
                    0xe0..=0xef => 2,
                    0xf0..=0xf4 => 3,
                    _ => return Err(invalid("invalid source UTF-8")),
                };
            }
        }
        Ok(())
    }
    async fn text(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 {
            if let Some(raw) = &mut self.raw_text
                && raw.ready(&self.budget).await?
            {
                return Err(invalid(
                    "accepted Responses text no longer matches its boundaries",
                ));
            }
            let p = self.escape.transform(&[], true, out)?;
            if p.finished {
                self.boundary()?;
                self.raw_text = None;
                self.phase = Phase::Fields;
                self.fragments(vec![F::literal(b"\"")]);
            }
            return Ok(p.written);
        }
        let budget = &self.budget;
        let stream = self.raw_text.as_mut().unwrap_or(&mut self.shared_text);
        if !stream.ready(budget).await? {
            return Err(invalid(
                "accepted Responses text no longer matches its boundaries",
            ));
        }
        let input = stream.input.as_ref().expect("ready source text");
        let count = (input.len() - stream.offset)
            .min(usize::try_from(self.remaining).unwrap_or(usize::MAX));
        let p = self.escape.transform(
            &input[stream.offset..stream.offset + count],
            count as u64 == self.remaining,
            out,
        )?;
        let input = input.clone();
        let slice_start = stream.offset;
        stream.offset += p.consumed;
        self.remaining -= p.consumed as u64;
        self.utf8(&input[slice_start..slice_start + p.consumed])?;
        if p.finished {
            if let Some(raw) = &mut self.raw_text
                && raw.ready(&self.budget).await?
            {
                return Err(invalid(
                    "accepted Responses text no longer matches its boundaries",
                ));
            }
            self.boundary()?;
            self.raw_text = None;
            self.phase = Phase::Fields;
            self.fragments(vec![F::literal(b"\"")]);
        }
        Ok(p.written)
    }
}
impl ByteCursor for Cursor {
    fn read_chunk(&mut self, mut buffer: ChargedBuffer) -> ReadSource<'_> {
        Box::pin(async move {
            let mut written = 0;
            while written < buffer.as_mut().len() {
                tokio::task::coop::consume_budget().await;
                if let Some(active) = &mut self.active {
                    let (count, done) = active
                        .copy(&mut buffer.as_mut()[written..], self.budget.clone())
                        .await?;
                    written += count;
                    if !done {
                        break;
                    }
                    self.active = None;
                }
                match self.phase {
                    Phase::Section => self.section().await?,
                    Phase::Fields => self.field().await?,
                    Phase::Text => {
                        let remaining = self.remaining;
                        let count = self.text(&mut buffer.as_mut()[written..]).await?;
                        written += count;
                        if count == 0
                            && remaining == self.remaining
                            && matches!(self.phase, Phase::Text)
                        {
                            break;
                        }
                    }
                    Phase::Validate => {
                        if self.raw_mode != Some(true)
                            && self.shared_text.ready(&self.budget).await?
                        {
                            return Err(invalid(
                                "accepted Responses text no longer matches its boundaries",
                            ));
                        }
                        self.boundary()?;
                        self.fragments(vec![F::literal(b"]")]);
                        self.phase = Phase::Complete;
                    }
                    Phase::Complete => break,
                }
            }
            Ok(SourceRead {
                buffer,
                bytes_read: written,
                eof: matches!(self.phase, Phase::Complete) && self.active.is_none(),
            })
        })
    }
}
