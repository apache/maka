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

//! Bounded source fragments shared by the native provider encoders.

use bytes::Bytes;

mod content_array;
mod object;
use maka_agent_facts::model::prompt_source::source::{JsonSource, SourceBytes, TextSource};

/// Escaped fragments exclude their surrounding JSON string quotes.
#[derive(Clone, Debug)]
pub(in crate::adapters) enum SourceFragment {
    Literal(Bytes),
    OwnedLiteral {
        bytes: Bytes,
        capacity: usize,
    },
    Raw(JsonSource),
    OwnedRaw {
        source: JsonSource,
        metadata_bytes: usize,
    },
    Text(TextSource),
    JsonString(JsonSource),
    OwnedJsonString {
        source: JsonSource,
        metadata_bytes: usize,
    },
    LossyText(SourceBytes),
    Base64(SourceBytes),
}
impl SourceFragment {
    fn inline_raw(&self) -> Option<&[u8]> {
        match self {
            Self::Literal(bytes) | Self::OwnedLiteral { bytes, .. } => Some(bytes),
            Self::Raw(source) | Self::OwnedRaw { source, .. } => match source.bytes() {
                SourceBytes::Inline(bytes) => Some(bytes),
                SourceBytes::Source(_) => None,
            },
            _ => None,
        }
    }
    pub(in crate::adapters) fn owned_raw(source: JsonSource, metadata_bytes: usize) -> Self {
        Self::OwnedRaw {
            source,
            metadata_bytes,
        }
    }
    pub(in crate::adapters) fn owned(bytes: Vec<u8>) -> Self {
        let capacity = bytes.capacity();
        Self::OwnedLiteral {
            bytes: Bytes::from(bytes),
            capacity,
        }
    }
    pub(in crate::adapters) fn literal(bytes: &'static [u8]) -> Self {
        Self::Literal(Bytes::from_static(bytes))
    }
}

#[derive(Clone)]
pub(in crate::adapters) struct SourceItem {
    pub fragments: std::sync::Arc<[SourceFragment]>,
    pub metadata: Option<maka_agent_facts::model::prompt_source::WireItemMetadata>,
    pub citation: Option<maka_agent_facts::model::prompt_source::NativeCitationDocument>,
    /// New codec adapter backing, recorded at creation before replay clones.
    pub owned_bytes: usize,
}

use maka_agent_facts::model::prompt_source::source::{
    ByteCursor, SourceBudget, TextEncoding, json,
};
use maka_provider_protocol::json_stream::pull::{
    Base64Encoder, JsonEscape, JsonStringDecoder, Transform, Utf8Lossy,
};
use std::{io, sync::Arc};

const INPUT_QUANTUM: usize = 2048;
const RAW_QUANTUM: usize = 8 * 1024;
const BASE64_INPUT_QUANTUM: usize = 8 * 1024;
// Two carried bytes plus final padding, without JSON's sixfold escape envelope.
const BASE64_OUTPUT_QUANTUM: usize = (BASE64_INPUT_QUANTUM + 2).div_ceil(3) * 4;
enum Input {
    Inline {
        bytes: Bytes,
        offset: usize,
    },
    Source {
        factory: Arc<dyn maka_agent_facts::model::prompt_source::source::ByteSource>,
        cursor: Option<Box<dyn ByteCursor>>,
    },
}
enum Conversion {
    Raw,
    Escape(JsonEscape),
    DecodeEscape {
        decoder: JsonStringDecoder,
        escape: JsonEscape,
    },
    Base64(Base64Encoder),
    Lossy {
        decoder: Utf8Lossy,
        escape: JsonEscape,
    },
}
/// Owns only codec state between pulls; every source read settles before return.
pub(in crate::adapters) struct FragmentCursor {
    owner: SourceFragment,
    input: Input,
    conversion: Conversion,
    finished: bool,
}
impl FragmentCursor {
    pub(in crate::adapters) fn new(fragment: SourceFragment) -> Self {
        let owner = fragment.clone();
        let (bytes, conversion) = match fragment {
            SourceFragment::Literal(bytes) | SourceFragment::OwnedLiteral { bytes, .. } => {
                (SourceBytes::Inline(bytes), Conversion::Raw)
            }
            SourceFragment::Raw(json) | SourceFragment::OwnedRaw { source: json, .. } => {
                (json.into_bytes(), Conversion::Raw)
            }
            SourceFragment::Text(text) => {
                let (bytes, encoding) = text.into_parts();
                (
                    bytes,
                    match encoding {
                        TextEncoding::Utf8 => Conversion::Escape(JsonEscape::new()),
                        TextEncoding::JsonString => Conversion::DecodeEscape {
                            decoder: JsonStringDecoder::new(),
                            escape: JsonEscape::new(),
                        },
                    },
                )
            }
            SourceFragment::LossyText(bytes) => (
                bytes,
                Conversion::Lossy {
                    decoder: Utf8Lossy::new(),
                    escape: JsonEscape::new(),
                },
            ),
            SourceFragment::JsonString(json)
            | SourceFragment::OwnedJsonString { source: json, .. } => {
                (json.into_bytes(), Conversion::Escape(JsonEscape::new()))
            }
            SourceFragment::Base64(bytes) => (bytes, Conversion::Base64(Base64Encoder::new())),
        };
        let input = match bytes {
            SourceBytes::Inline(bytes) => Input::Inline { bytes, offset: 0 },
            SourceBytes::Source(source) => Input::Source {
                factory: source,
                cursor: None,
            },
        };
        Self {
            owner,
            input,
            conversion,
            finished: false,
        }
    }
    pub(in crate::adapters) async fn next(
        &mut self,
        budget: Arc<dyn SourceBudget>,
    ) -> io::Result<Option<Bytes>> {
        if self.finished {
            return Ok(None);
        }
        if let (Input::Inline { bytes, offset }, Conversion::Escape(_)) =
            (&mut self.input, &self.conversion)
        {
            let end = (*offset + INPUT_QUANTUM).min(bytes.len());
            if json::plain_prefix(&bytes[*offset..end]) == end - *offset {
                let part = bytes.slice(*offset..end);
                *offset = end;
                self.finished = end == bytes.len();
                return Ok(Some(part));
            }
        }
        if !matches!((&self.input, &self.conversion), (Input::Inline{bytes, ..}, Conversion::Raw) if bytes.len() <= RAW_QUANTUM)
        {
            tokio::task::coop::consume_budget().await;
        }
        if matches!(self.conversion, Conversion::Raw) {
            match &mut self.input {
                Input::Inline { bytes, offset } => {
                    let end = (*offset + RAW_QUANTUM).min(bytes.len());
                    let part = bytes.slice(*offset..end);
                    *offset = end;
                    self.finished = end == bytes.len();
                    return Ok(Some(part));
                }
                Input::Source { factory, cursor } => {
                    let quantum = factory.len().map_or(INPUT_QUANTUM, |len| {
                        quantum_for_source(Some(len), RAW_QUANTUM)
                    });
                    let mut buffer = budget.allocate(quantum).await?;
                    buffer.limit(quantum);
                    let source = cursor.get_or_insert_with(|| factory.open(budget.clone()));
                    let mut read = source.read_chunk(buffer).await?;
                    read.buffer = read.buffer.retain_owner(self.owner.clone());
                    if read.bytes_read == 0 && !read.eof {
                        return Err(io::Error::other("source made no progress"));
                    }
                    self.finished = read.eof;
                    return Ok(Some(read.buffer.into_bytes(read.bytes_read)));
                }
            }
        }
        if matches!(self.conversion, Conversion::Base64(_)) {
            return self.next_base64(budget).await;
        }
        // Reserve the whole transform envelope before starting an accepted read.
        let quantum = match self.conversion {
            Conversion::Lossy { .. } => 512,
            _ => INPUT_QUANTUM,
        };
        let input_len = match &self.input {
            Input::Inline { bytes, offset } => quantum.min(bytes.len() - *offset),
            Input::Source { factory, .. } => quantum_for_source(factory.len(), quantum),
        };
        let mut input_buffer = match self.input {
            Input::Source { .. } => Some(budget.allocate(input_len).await?),
            Input::Inline { .. } => None,
        };
        let scratch_len = match self.conversion {
            Conversion::Lossy { .. } => input_len * 3 + 8,
            Conversion::DecodeEscape { .. } => input_len + 8,
            _ => 0,
        };
        let mut scratch = if scratch_len > 0 {
            Some(budget.allocate(scratch_len).await?)
        } else {
            None
        };
        let mut output = budget.allocate(input_len.max(scratch_len) * 6 + 16).await?;
        let (input, eof) = match &mut self.input {
            Input::Inline { bytes, offset } => {
                let end = *offset + input_len;
                let part = &bytes[*offset..end];
                *offset = end;
                (part, end == bytes.len())
            }
            Input::Source { factory, cursor } => {
                let source = cursor.get_or_insert_with(|| factory.open(budget.clone()));
                let mut buffer = input_buffer.take().expect("source input allocation");
                buffer.limit(input_len);
                let read = source.read_chunk(buffer).await?;
                if read.bytes_read == 0 && !read.eof {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "source made no progress",
                    ));
                }
                input_buffer = Some(read.buffer);
                let buffer = input_buffer.as_ref().expect("completed source read");
                (&buffer.as_ref()[..read.bytes_read], read.eof)
            }
        };
        let (written, finished) = match &mut self.conversion {
            Conversion::Raw | Conversion::Base64(_) => unreachable!("dedicated read path"),
            Conversion::Escape(escape) => (escape_bytes(escape, input, output.as_mut())?, eof),
            Conversion::Lossy { decoder, escape } => {
                let scratch = scratch.as_mut().expect("lossy decode allocation");
                let decoded = decoder.transform(input, eof, scratch.as_mut())?;
                require_consumed(decoded.consumed, input.len())?;
                let written = escape_bytes(
                    escape,
                    &scratch.as_ref()[..decoded.written],
                    output.as_mut(),
                )?;
                (written, decoded.finished)
            }
            Conversion::DecodeEscape { decoder, escape } => {
                let scratch = scratch.as_mut().expect("JSON decode allocation");
                let decoded = decoder.transform(input, eof, scratch.as_mut())?;
                require_consumed(decoded.consumed, input.len())?;
                let written = escape_bytes(
                    escape,
                    &scratch.as_ref()[..decoded.written],
                    output.as_mut(),
                )?;
                (written, decoded.finished)
            }
        };
        self.finished = finished;
        if eof && !finished {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "truncated source transform",
            ));
        }
        output = output.retain_owner(self.owner.clone());
        Ok(Some(output.into_bytes(written)))
    }
    async fn next_base64(&mut self, budget: Arc<dyn SourceBudget>) -> io::Result<Option<Bytes>> {
        let input_buffer = if matches!(self.input, Input::Source { .. }) {
            let mut buffer = budget.allocate(BASE64_INPUT_QUANTUM).await?;
            buffer.limit(BASE64_INPUT_QUANTUM);
            Some(buffer)
        } else {
            None
        };
        let mut output = budget.allocate(BASE64_OUTPUT_QUANTUM).await?;
        output.limit(BASE64_OUTPUT_QUANTUM);
        let (input, eof) = match &mut self.input {
            Input::Inline { bytes, offset } => {
                let end = (*offset + BASE64_INPUT_QUANTUM).min(bytes.len());
                let input = bytes.slice(*offset..end);
                *offset = end;
                (input, end == bytes.len())
            }
            Input::Source { factory, cursor } => {
                // Both buffers are admitted before opening an accepted source read.
                let source = cursor.get_or_insert_with(|| factory.open(budget.clone()));
                let read = source
                    .read_chunk(input_buffer.expect("source input buffer"))
                    .await?;
                if read.bytes_read == 0 && !read.eof {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "source made no progress",
                    ));
                }
                (read.buffer.into_bytes(read.bytes_read), read.eof)
            }
        };
        let Conversion::Base64(transform) = &mut self.conversion else {
            unreachable!("media conversion")
        };
        let progress = transform.transform(&input, eof, output.as_mut())?;
        require_consumed(progress.consumed, input.len())?;
        self.finished = progress.finished;
        if eof && !self.finished {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "truncated source transform",
            ));
        }
        output = output.retain_owner(self.owner.clone());
        Ok(Some(output.into_bytes(progress.written)))
    }
}
fn quantum_for_source(len: Option<u64>, limit: usize) -> usize {
    len.map_or(limit, |len| len.clamp(1, limit as u64) as usize)
}

/// Output covers the full escape envelope, so the codec settles at each escape.
fn escape_bytes(
    escape: &mut JsonEscape,
    mut input: &[u8],
    mut out: &mut [u8],
) -> io::Result<usize> {
    let capacity = out.len();
    loop {
        let at = json::plain_prefix(input);
        let (prefix, tail) = input.split_at(at);
        out[..at].copy_from_slice(prefix);
        if tail.is_empty() {
            return Ok(capacity - out.len() + at);
        }
        let progress = escape.transform(&tail[..1], true, &mut out[at..])?;
        out = &mut out[at + progress.written..];
        input = &tail[1..];
    }
}

fn require_consumed(consumed: usize, expected: usize) -> io::Result<()> {
    if consumed == expected {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "transform exceeded its reserved envelope",
        ))
    }
}

pub(in crate::adapters) async fn is_empty_text(
    text: &TextSource,
    budget: Arc<dyn SourceBudget>,
) -> io::Result<bool> {
    if let Some(measure) = text.measure() {
        return Ok(measure.bytes == 0);
    }
    match (text.encoding(), text.bytes().len()) {
        (TextEncoding::Utf8, Some(len)) => Ok(len == 0),
        (TextEncoding::JsonString, Some(len)) if len > 2 => Ok(false),
        (TextEncoding::JsonString, Some(2)) => match text.bytes() {
            SourceBytes::Inline(bytes) if bytes.as_ref() == b"\"\"" => Ok(true),
            _ => escaped_equals(text, b"", budget).await,
        },
        _ => escaped_equals(text, b"", budget).await,
    }
}

pub(in crate::adapters) async fn escaped_equals(
    text: &TextSource,
    expected: &[u8],
    budget: Arc<dyn SourceBudget>,
) -> io::Result<bool> {
    let mut cursor = FragmentCursor::new(SourceFragment::Text(text.clone()));
    let mut offset = 0;
    while let Some(bytes) = cursor.next(budget.clone()).await? {
        let Some(wanted) = expected.get(offset..offset + bytes.len()) else {
            return Ok(false);
        };
        if bytes.as_ref() != wanted {
            return Ok(false);
        }
        offset += bytes.len();
    }
    Ok(offset == expected.len())
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::adapters) enum MediaKind {
    Image,
    Video,
    AudioWav,
    AudioMp3,
    AudioOther,
    Pdf,
    Text,
    Other,
}
pub(in crate::adapters) async fn starts_with(
    text: &TextSource,
    expected: &[u8],
    budget: Arc<dyn SourceBudget>,
) -> io::Result<bool> {
    let mut cursor = FragmentCursor::new(SourceFragment::Text(text.clone()));
    let mut offset = 0;
    while let Some(bytes) = cursor.next(budget.clone()).await? {
        let count = bytes.len().min(expected.len() - offset);
        if bytes[..count] != expected[offset..offset + count] {
            return Ok(false);
        }
        offset += count;
        if offset == expected.len() {
            return Ok(true);
        }
    }
    Ok(false)
}
pub(in crate::adapters) async fn media_kind(
    text: &TextSource,
    budget: Arc<dyn SourceBudget>,
) -> io::Result<MediaKind> {
    if starts_with(text, b"image/", budget.clone()).await? {
        return Ok(MediaKind::Image);
    }
    if starts_with(text, b"video/", budget.clone()).await? {
        return Ok(MediaKind::Video);
    }
    if starts_with(text, b"audio/", budget.clone()).await? {
        return Ok(
            if escaped_equals(text, b"audio/wav", budget.clone()).await? {
                MediaKind::AudioWav
            } else if escaped_equals(text, b"audio/mp3", budget.clone()).await?
                || escaped_equals(text, b"audio/mpeg", budget).await?
            {
                MediaKind::AudioMp3
            } else {
                MediaKind::AudioOther
            },
        );
    }
    if escaped_equals(text, b"application/pdf", budget.clone()).await? {
        return Ok(MediaKind::Pdf);
    }
    if starts_with(text, b"text/", budget).await? {
        return Ok(MediaKind::Text);
    }
    Ok(MediaKind::Other)
}
pub(in crate::adapters) fn quoted(text: TextSource) -> Vec<SourceFragment> {
    vec![
        SourceFragment::literal(b"\""),
        SourceFragment::Text(text),
        SourceFragment::literal(b"\""),
    ]
}

/// Apply explicit provider fields while retaining the source object's insertion order.
pub(in crate::adapters) fn chat_content_array(
    parts: Arc<
        dyn maka_agent_facts::model::prompt_source::source::RecipeSource<
                maka_agent_facts::model::prompt_source::source::ContentRecipe,
            >,
    >,
    language: maka_agent_facts::language::Language,
) -> io::Result<Vec<SourceFragment>> {
    content_array::plan(parts, content_array::Codec::Chat, language)
}
pub(in crate::adapters) fn chat_textual_array(
    parts: Arc<
        dyn maka_agent_facts::model::prompt_source::source::RecipeSource<
                maka_agent_facts::model::prompt_source::source::ContentRecipe,
            >,
    >,
    language: maka_agent_facts::language::Language,
) -> io::Result<Vec<SourceFragment>> {
    content_array::textual(parts, language)
}
pub(in crate::adapters) fn responses_content_array(
    parts: Arc<
        dyn maka_agent_facts::model::prompt_source::source::RecipeSource<
                maka_agent_facts::model::prompt_source::source::ContentRecipe,
            >,
    >,
    media_transport: maka_agent_facts::configuration::MediaTransportCapabilities,
    staged: Option<Arc<std::collections::BTreeMap<usize, String>>>,
) -> io::Result<Vec<SourceFragment>> {
    content_array::plan(
        parts,
        content_array::Codec::Responses {
            media_transport,
            staged,
        },
        maka_agent_facts::language::Language::EN,
    )
}
pub(in crate::adapters) fn content_array_allocation() -> io::Result<usize> {
    content_array::allocation()
}

pub(in crate::adapters) fn object_allocation_shape(
    arities: &[usize],
    child_owned: usize,
) -> io::Result<usize> {
    object::allocation_shape(arities, child_owned)
}
pub(in crate::adapters) async fn object_with_fields(
    source: Option<JsonSource>,
    fields: Vec<(&'static str, Vec<SourceFragment>)>,
    _budget: Arc<dyn SourceBudget>,
) -> io::Result<Vec<SourceFragment>> {
    object::plan(source, fields, Vec::new(), false)
}
pub(in crate::adapters) async fn object_with_overlay(
    fields: Vec<(&'static str, Vec<SourceFragment>)>,
    overlay: Option<JsonSource>,
    budget: Arc<dyn SourceBudget>,
) -> io::Result<Vec<SourceFragment>> {
    object_with_overlay_and_final(fields, overlay, Vec::new(), budget).await
}
pub(in crate::adapters) async fn object_with_overlay_and_final(
    fields: Vec<(&'static str, Vec<SourceFragment>)>,
    overlay: Option<JsonSource>,
    finals: Vec<(&'static str, Vec<SourceFragment>)>,
    budget: Arc<dyn SourceBudget>,
) -> io::Result<Vec<SourceFragment>> {
    let overlay = match overlay {
        Some(source)
            if maka_agent_facts::model::prompt_source::source::json::kind(&source, budget)
                .await?
                == maka_agent_facts::model::prompt_source::source::json::JsonKind::Object =>
        {
            Some(source)
        }
        _ => None,
    };
    object::plan(overlay, fields, finals, true)
}
pub(in crate::adapters) trait FragmentList {
    fn get(&self, index: usize) -> Option<&SourceFragment>;
}

impl FragmentList for Arc<[SourceFragment]> {
    fn get(&self, index: usize) -> Option<&SourceFragment> {
        self.as_ref().get(index)
    }
}

pub(in crate::adapters) struct FragmentSequence<T = Arc<[SourceFragment]>> {
    items: T,
    index: usize,
    current: Option<FragmentCursor>,
    pending: Option<Bytes>,
    offset: usize,
}
impl<T: FragmentList> FragmentSequence<T> {
    pub(in crate::adapters) fn new(items: T) -> Self {
        Self {
            items,
            index: 0,
            current: None,
            pending: None,
            offset: 0,
        }
    }
    pub(in crate::adapters) async fn copy(
        &mut self,
        out: &mut [u8],
        budget: Arc<dyn SourceBudget>,
    ) -> io::Result<(usize, bool)> {
        let mut written = 0;
        while written < out.len() {
            if let Some(bytes) = &self.pending {
                let count = copy_bytes(bytes, &mut self.offset, &mut out[written..]);
                written += count;
                if self.offset < bytes.len() {
                    return Ok((written, false));
                }
                self.pending = None;
                self.offset = 0;
                continue;
            }
            if let Some(current) = &mut self.current {
                if let Some(bytes) = current.next(budget.clone()).await? {
                    if !bytes.is_empty() {
                        self.pending = Some(bytes)
                    }
                    continue;
                }
                self.current = None;
            }
            let Some(fragment) = self.items.get(self.index) else {
                return Ok((written, true));
            };
            if let Some(bytes) = fragment.inline_raw() {
                written += copy_bytes(bytes, &mut self.offset, &mut out[written..]);
                if self.offset < bytes.len() {
                    return Ok((written, false));
                }
                self.offset = 0;
            } else {
                self.current = Some(FragmentCursor::new(fragment.clone()));
            }
            self.index += 1;
        }
        Ok((written, false))
    }
}

fn copy_bytes(bytes: &[u8], offset: &mut usize, out: &mut [u8]) -> usize {
    let count = out.len().min(bytes.len() - *offset);
    out[..count].copy_from_slice(&bytes[*offset..*offset + count]);
    *offset += count;
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::responses::files::FixedBudget;
    use maka_agent_facts::model::prompt_source::source::{
        ByteSource, ChargedBuffer, DecodedTextMeasure, ReadSource, SourceRead,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingSource {
        bytes: Bytes,
        known_len: bool,
        opens: Arc<AtomicUsize>,
    }

    impl CountingSource {
        fn new(bytes: &'static [u8], known_len: bool) -> (Arc<Self>, Arc<AtomicUsize>) {
            let opens = Arc::new(AtomicUsize::new(0));
            (
                Arc::new(Self {
                    bytes: Bytes::from_static(bytes),
                    known_len,
                    opens: opens.clone(),
                }),
                opens,
            )
        }
    }

    struct SliceCursor {
        bytes: Bytes,
        pos: usize,
    }

    impl ByteSource for CountingSource {
        fn len(&self) -> Option<u64> {
            self.known_len.then_some(self.bytes.len() as u64)
        }

        fn open(&self, _budget: Arc<dyn SourceBudget>) -> Box<dyn ByteCursor> {
            self.opens.fetch_add(1, Ordering::Relaxed);
            Box::new(SliceCursor {
                bytes: self.bytes.clone(),
                pos: 0,
            })
        }
    }

    impl ByteCursor for SliceCursor {
        fn read_chunk(&mut self, mut buffer: ChargedBuffer) -> ReadSource<'_> {
            Box::pin(async move {
                let remaining = self.bytes.len() - self.pos;
                let n = remaining.min(buffer.as_mut().len());
                buffer.as_mut()[..n].copy_from_slice(&self.bytes[self.pos..self.pos + n]);
                self.pos += n;
                Ok(SourceRead {
                    buffer,
                    bytes_read: n,
                    eof: self.pos == self.bytes.len(),
                })
            })
        }
    }

    #[tokio::test]
    async fn is_empty_text_uses_fast_paths_and_preserves_fallback_and_errors() {
        let budget: Arc<dyn SourceBudget> = Arc::new(FixedBudget);

        for (decoded_bytes, expected) in [(0, true), (5, false)] {
            let (src, opens) = CountingSource::new(br#""ignored""#, false);
            let text = TextSource::measured(
                SourceBytes::Source(src),
                TextEncoding::JsonString,
                DecodedTextMeasure {
                    bytes: decoded_bytes,
                    sha256: [0; 32],
                },
            );
            assert_eq!(
                is_empty_text(&text, budget.clone()).await.unwrap(),
                expected
            );
            assert_eq!(opens.load(Ordering::Relaxed), 0);
        }

        for (raw, expected) in [(b"".as_slice(), true), (b"hello".as_slice(), false)] {
            let (src, opens) = CountingSource::new(raw, true);
            let text = TextSource::new(SourceBytes::Source(src), TextEncoding::Utf8);
            assert_eq!(
                is_empty_text(&text, budget.clone()).await.unwrap(),
                expected
            );
            assert_eq!(opens.load(Ordering::Relaxed), 0);
        }

        let inline_empty = TextSource::new(
            SourceBytes::Inline(Bytes::from_static(br#""""#)),
            TextEncoding::JsonString,
        );
        assert!(is_empty_text(&inline_empty, budget.clone()).await.unwrap());

        let (backed_empty, empty_opens) = CountingSource::new(br#""""#, true);
        let text_empty =
            TextSource::new(SourceBytes::Source(backed_empty), TextEncoding::JsonString);
        assert!(is_empty_text(&text_empty, budget.clone()).await.unwrap());
        assert_eq!(empty_opens.load(Ordering::Relaxed), 1);

        let (backed_nonempty, nonempty_opens) = CountingSource::new(br#""hello""#, true);
        let text_nonempty = TextSource::new(
            SourceBytes::Source(backed_nonempty),
            TextEncoding::JsonString,
        );
        assert!(!is_empty_text(&text_nonempty, budget.clone()).await.unwrap());
        assert_eq!(nonempty_opens.load(Ordering::Relaxed), 0);

        for invalid in [
            b"".as_slice(),
            br#"""#.as_slice(),
            b"ab".as_slice(),
            br#""a"#.as_slice(),
        ] {
            let inline = TextSource::new(
                SourceBytes::Inline(Bytes::from_static(invalid)),
                TextEncoding::JsonString,
            );
            let expected_kind = escaped_equals(&inline, b"", budget.clone())
                .await
                .unwrap_err()
                .kind();
            assert_eq!(
                is_empty_text(&inline, budget.clone())
                    .await
                    .unwrap_err()
                    .kind(),
                expected_kind
            );

            let (backed, opens) = CountingSource::new(invalid, true);
            let backed_text =
                TextSource::new(SourceBytes::Source(backed), TextEncoding::JsonString);
            assert_eq!(
                is_empty_text(&backed_text, budget.clone())
                    .await
                    .unwrap_err()
                    .kind(),
                expected_kind
            );
            assert_eq!(opens.load(Ordering::Relaxed), 1);
        }

        for (raw, encoding, expected) in [
            (b"".as_slice(), TextEncoding::Utf8, Ok(true)),
            (b"x".as_slice(), TextEncoding::Utf8, Ok(false)),
            (b"\"\"".as_slice(), TextEncoding::JsonString, Ok(true)),
            (b"\"hi\"".as_slice(), TextEncoding::JsonString, Ok(false)),
            (
                b"ab".as_slice(),
                TextEncoding::JsonString,
                Err(io::ErrorKind::InvalidData),
            ),
            (
                b"abc".as_slice(),
                TextEncoding::JsonString,
                Err(io::ErrorKind::InvalidData),
            ),
        ] {
            let (src, opens) = CountingSource::new(raw, false);
            let text = TextSource::new(SourceBytes::Source(src), encoding);
            let actual = is_empty_text(&text, budget.clone()).await;
            match expected {
                Ok(flag) => assert_eq!(actual.unwrap(), flag),
                Err(kind) => assert_eq!(actual.unwrap_err().kind(), kind),
            }
            assert_eq!(opens.load(Ordering::Relaxed), 1);
        }
    }
}
