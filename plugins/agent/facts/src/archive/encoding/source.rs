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

use super::{
    MEDIA_MIME_PREFIX, MEDIA_PREFIX, MEDIA_SUFFIX, index, key_prefix_order, key_units, number,
};
use crate::{
    model::prompt_source::source::{
        ByteCursor, ByteSource, ChargedBuffer, JsonSource, NextRecipe, ReadSource, RecipeCursor,
        RecipeSource, SourceBudget, SourceBytes, SourceRead, TextEncoding, TextSource,
        json::{
            self, ArrayCursor, JsonFieldSpans, JsonKind, JsonValue, ObjectCursor,
            number::NumberValidator,
        },
        text,
    },
    tool_output::DURABLE_TOOL_PROJECTION_FAILURE_MESSAGE,
};
use bytes::Bytes;
use std::{cmp::Reverse, collections::BinaryHeap, io, mem::size_of, ops::Range, sync::Arc};

/// Archive body bytes, not the original projection JSON or decoded text bytes.
/// The supplied source retains its original custody; this adapter has no locator.
pub fn projection_source(projection: JsonSource) -> Arc<dyn ByteSource> {
    encoded(projection, Mode::Projection)
}

/// The strict, key-sorted JSON bytes hashed by `projection_digest`.
/// This stream is separate from the archive body hashed by `body_sha256`.
pub fn projection_identity_source(projection: JsonSource) -> Arc<dyn ByteSource> {
    encoded(projection, Mode::Json(true))
}

#[derive(Clone, Copy)]
enum Mode {
    Projection,
    Json(bool),
    Parts,
    Part,
}
struct Encoded {
    source: JsonSource,
    mode: Mode,
}
fn encoded(source: JsonSource, mode: Mode) -> Arc<dyn ByteSource> {
    Arc::new(Encoded { source, mode })
}
fn child(source: JsonSource, mode: Mode) -> SourceBytes {
    SourceBytes::Source(encoded(source, mode))
}
fn literal(bytes: &'static [u8]) -> SourceBytes {
    SourceBytes::Inline(Bytes::from_static(bytes))
}
fn inline_text(value: &'static str) -> TextSource {
    TextSource::new(literal(value.as_bytes()), TextEncoding::Utf8)
}
fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
impl ByteSource for Encoded {
    fn len(&self) -> Option<u64> {
        None
    }
    fn open(&self, budget: Arc<dyn SourceBudget>) -> Box<dyn ByteCursor> {
        Box::new(Cursor {
            plan: Plan::Init(self.source.clone(), self.mode),
            active: None,
            budget,
            metadata: None,
            owner: Arc::new(self.source.clone()),
            failed: false,
        })
    }
}

enum Plan {
    Init(JsonSource, Mode),
    Sequence([Option<SourceBytes>; 5]),
    Array {
        cursor: ArrayCursor,
        mode: Mode,
        first: bool,
        nonempty: bool,
    },
    SortedObject {
        fields: Directory,
        at: usize,
    },
    Object {
        fields: Box<EcmaFields>,
        first: bool,
    },
    Done,
}
fn sequence<const N: usize>(parts: [SourceBytes; N]) -> Plan {
    assert!(N <= 5, "archive sequence exceeds its fixed slots");
    let mut slots = std::array::from_fn(|_| None);
    for (slot, part) in slots.iter_mut().zip(parts) {
        *slot = Some(part);
    }
    Plan::Sequence(slots)
}
struct Cursor {
    plan: Plan,
    active: Option<Box<dyn ByteCursor>>,
    budget: Arc<dyn SourceBudget>,
    metadata: Option<ChargedBuffer>,
    owner: Arc<dyn Send + Sync>,
    failed: bool,
}
impl ByteCursor for Cursor {
    fn read_chunk(&mut self, buffer: ChargedBuffer) -> ReadSource<'_> {
        Box::pin(async move {
            if self.failed {
                return Err(invalid("archive cursor previously failed"));
            }
            let result = self.read(buffer).await;
            self.failed |= result.is_err();
            result
        })
    }
}
impl Cursor {
    async fn read(&mut self, mut buffer: ChargedBuffer) -> io::Result<SourceRead> {
        if buffer.as_ref().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "empty archive work buffer",
            ));
        }
        if self.metadata.is_none() {
            // Reserve cursor/control metadata as well as the separately charged
            // key directory. No opaque value length contributes to this charge.
            self.metadata = Some(self.budget.allocate(size_of::<Self>() * 2).await?);
        }
        loop {
            if let Some(active) = &mut self.active {
                let read = active.read_chunk(buffer).await?;
                if read.bytes_read > read.buffer.as_ref().len()
                    || (read.bytes_read == 0 && !read.eof)
                {
                    return Err(invalid("invalid archive child read"));
                }
                if read.eof {
                    self.active = None;
                }
                if read.bytes_read != 0 {
                    return Ok(SourceRead {
                        buffer: read.buffer.retain_owner(self.owner.clone()),
                        bytes_read: read.bytes_read,
                        eof: false,
                    });
                }
                buffer = read.buffer;
                continue;
            }
            let next = match &mut self.plan {
                Plan::Init(source, mode) => {
                    // Keep initialization out of every recursive cursor's read future.
                    let plan =
                        Box::pin(initialize(source.clone(), *mode, self.budget.clone())).await?;
                    self.plan = plan;
                    continue;
                }
                Plan::Sequence(parts) => {
                    if let Some(part) = parts.iter_mut().find_map(Option::take) {
                        Some(part)
                    } else {
                        self.plan = Plan::Done;
                        None
                    }
                }
                Plan::Array {
                    cursor,
                    mode,
                    first,
                    nonempty,
                } => match cursor.next().await? {
                    Some(value) => {
                        let prefix = if *first { b"[" as &'static [u8] } else { b"," };
                        *first = false;
                        Some(joined([literal(prefix), child(value.source, *mode)]))
                    }
                    None => {
                        if *nonempty && *first {
                            return Err(invalid("invalid archive content"));
                        }
                        let end = if *first { b"[]" as &'static [u8] } else { b"]" };
                        self.plan = Plan::Done;
                        Some(literal(end))
                    }
                },
                Plan::SortedObject { fields, at } => {
                    if *at == fields.len() {
                        let end = if *at == 0 {
                            b"{}" as &'static [u8]
                        } else {
                            b"}"
                        };
                        self.plan = Plan::Done;
                        Some(literal(end))
                    } else {
                        let (key, value) = fields.field(*at)?;
                        let next = object_field(
                            *at == 0,
                            text::json_string(key, self.budget.clone()).into_bytes(),
                            value,
                            true,
                        );
                        *at += 1;
                        Some(next)
                    }
                }
                Plan::Object { fields, first } => {
                    if let Some((key, value)) = fields.next(self.budget.clone()).await? {
                        let next = object_field(*first, key, value, false);
                        *first = false;
                        Some(next)
                    } else {
                        let end = if *first { b"{}" as &'static [u8] } else { b"}" };
                        self.plan = Plan::Done;
                        Some(literal(end))
                    }
                }
                Plan::Done => {
                    return Ok(SourceRead {
                        buffer: buffer.retain_owner(self.owner.clone()),
                        bytes_read: 0,
                        eof: true,
                    });
                }
            };
            if let Some(next) = next {
                self.active = Some(next.open(self.budget.clone()));
            }
        }
    }
}

struct Joined([Option<SourceBytes>; 5]);
fn joined<const N: usize>(parts: [SourceBytes; N]) -> SourceBytes {
    let Plan::Sequence(parts) = sequence(parts) else {
        unreachable!()
    };
    SourceBytes::Source(Arc::new(Joined(parts)))
}
impl ByteSource for Joined {
    fn len(&self) -> Option<u64> {
        None
    }
    fn open(&self, budget: Arc<dyn SourceBudget>) -> Box<dyn ByteCursor> {
        Box::new(Cursor {
            plan: Plan::Sequence(self.0.clone()),
            active: None,
            budget,
            metadata: None,
            owner: Arc::new(self.0.clone()),
            failed: false,
        })
    }
}

pub(crate) enum ProjectionBody {
    Text(TextSource),
    Json(JsonValue),
    Content(JsonSource),
}

pub(crate) async fn projection_body(
    source: &JsonSource,
    budget: Arc<dyn SourceBudget>,
) -> io::Result<ProjectionBody> {
    let [kind, text_value, value, parts] =
        schema(source, ["kind", "text", "value", "parts"], budget.clone()).await?;
    let kind = required(kind)?.text()?;
    if json::text_eq(&kind, "text", budget.clone()).await? && value.is_none() && parts.is_none() {
        Ok(ProjectionBody::Text(required(text_value)?.text()?))
    } else if json::text_eq(&kind, "json", budget.clone()).await?
        && text_value.is_none()
        && parts.is_none()
    {
        Ok(ProjectionBody::Json(required(value)?))
    } else if json::text_eq(&kind, "content", budget.clone()).await?
        && text_value.is_none()
        && value.is_none()
    {
        Ok(ProjectionBody::Content(required(parts)?.source))
    } else if json::text_eq(&kind, "failure", budget.clone()).await?
        && text_value.is_none()
        && value.is_none()
        && parts.is_none()
    {
        Ok(ProjectionBody::Text(inline_text(
            DURABLE_TOOL_PROJECTION_FAILURE_MESSAGE,
        )))
    } else {
        Err(invalid("invalid durable projection"))
    }
}

async fn initialize(
    source: JsonSource,
    mode: Mode,
    budget: Arc<dyn SourceBudget>,
) -> io::Result<Plan> {
    match mode {
        Mode::Projection => match projection_body(&source, budget.clone()).await? {
            ProjectionBody::Text(text) => {
                Ok(sequence([text::json_string(text, budget).into_bytes()]))
            }
            ProjectionBody::Json(value) => Ok(Plan::Init(value.source, Mode::Json(false))),
            ProjectionBody::Content(parts) => Ok(Plan::Init(parts, Mode::Parts)),
        },
        Mode::Parts => Ok(Plan::Array {
            cursor: ArrayCursor::open(source, budget).await?,
            mode: Mode::Part,
            first: true,
            nonempty: true,
        }),
        Mode::Part => {
            let part = part_text(source, budget.clone()).await?;
            Ok(sequence([
                literal(b"{\"type\":\"text\",\"text\":"),
                text::json_string(part, budget).into_bytes(),
                literal(b"}"),
            ]))
        }
        Mode::Json(stable) => match json::kind(&source, budget.clone()).await? {
            JsonKind::Array => Ok(Plan::Array {
                cursor: ArrayCursor::open(source, budget).await?,
                mode: Mode::Json(stable),
                first: true,
                nonempty: false,
            }),
            JsonKind::Object if stable => Ok(Plan::SortedObject {
                fields: Directory::open(source, budget).await?,
                at: 0,
            }),
            JsonKind::Object => Ok(Plan::Object {
                fields: Box::new(EcmaFields::open(source, budget).await?),
                first: true,
            }),
            JsonKind::String => Ok(sequence([text::json_string(
                TextSource::new(source.into_bytes(), TextEncoding::JsonString),
                budget,
            )
            .into_bytes()])),
            JsonKind::Number => {
                let mut cursor = source.bytes().open(budget.clone());
                let mut buffer = budget.allocate(1024).await?;
                let mut number_value = NumberValidator::new();
                loop {
                    let read = cursor.read_chunk(buffer).await?;
                    checked_read(&read)?;
                    for byte in &read.buffer.as_ref()[..read.bytes_read] {
                        number_value.push(*byte)?;
                    }
                    buffer = read.buffer;
                    if read.eof {
                        break;
                    }
                }
                let value = number_value.into_representative_value()?;
                let token = number(value.as_number().ok_or_else(|| invalid("invalid number"))?)
                    .map_err(invalid)?;
                Ok(sequence([SourceBytes::Inline(Bytes::from(token))]))
            }
            JsonKind::Bool => Ok(sequence([literal(
                if json::bool_value(&source, budget).await? {
                    b"true"
                } else {
                    b"false"
                },
            )])),
            JsonKind::Null => Ok(sequence([literal(b"null")])),
        },
    }
}
fn checked_read(read: &SourceRead) -> io::Result<()> {
    if read.bytes_read > read.buffer.as_ref().len() || (read.bytes_read == 0 && !read.eof) {
        return Err(invalid("invalid archive source read"));
    }
    Ok(())
}
fn required(value: Option<JsonValue>) -> io::Result<JsonValue> {
    value.ok_or_else(|| invalid("missing projection field"))
}
async fn schema<const N: usize>(
    source: &JsonSource,
    names: [&str; N],
    budget: Arc<dyn SourceBudget>,
) -> io::Result<[Option<JsonValue>; N]> {
    let mut values: [Option<JsonValue>; N] = std::array::from_fn(|_| None);
    let mut cursor = ObjectCursor::open(source.clone(), budget).await?;
    while let Some((field, selected)) = cursor.next_named(names.iter().copied()).await? {
        let selected = selected.ok_or_else(|| invalid("unknown projection field"))?;
        if values[selected].is_some() {
            return Err(invalid("duplicate projection field"));
        }
        values[selected] = Some(field.value);
    }
    Ok(values)
}

async fn part_text(source: JsonSource, budget: Arc<dyn SourceBudget>) -> io::Result<TextSource> {
    let [kind, text_value, image, audio, video] = schema(
        &source,
        ["kind", "text", "image", "audio", "video"],
        budget.clone(),
    )
    .await?;
    let kind = required(kind)?.text()?;
    let media = match (text_value, image, audio, video) {
        (Some(text), None, None, None) if json::text_eq(&kind, "text", budget.clone()).await? => {
            return text.text();
        }
        (None, Some(image), None, None)
            if json::text_eq(&kind, "artifact", budget.clone()).await? =>
        {
            let [mime, reference, detail] =
                schema(&image.source, ["mimeType", "ref", "detail"], budget.clone()).await?;
            if let Some(detail) = detail
                && detail.kind != JsonKind::Null
            {
                let detail = detail.text()?;
                let mut valid = false;
                for name in ["auto", "low", "high", "original"] {
                    valid |= json::text_eq(&detail, name, budget.clone()).await?;
                }
                if !valid {
                    return Err(invalid("invalid image detail"));
                }
            }
            (required(mime)?.text()?, required(reference)?.source)
        }
        (None, None, Some(media), None)
            if json::text_eq(&kind, "audio", budget.clone()).await? =>
        {
            media_fields(media, budget.clone()).await?
        }
        (None, None, None, Some(media))
            if json::text_eq(&kind, "video", budget.clone()).await? =>
        {
            media_fields(media, budget.clone()).await?
        }
        _ => return Err(invalid("invalid projection part")),
    };
    let [kind, session, path] = schema(
        &media.1,
        ["kind", "sessionId", "relativePath"],
        budget.clone(),
    )
    .await?;
    if !json::text_eq(&required(kind)?.text()?, "session_file", budget.clone()).await? {
        return Err(invalid("archive media must be Session-owned"));
    }
    required(session)?.text()?;
    let path = text::json_string(required(path)?.text()?, budget.clone());
    Ok(text::concat(
        Arc::new(TextPieces([
            inline_text(MEDIA_PREFIX),
            path,
            inline_text(MEDIA_MIME_PREFIX),
            media.0,
            inline_text(MEDIA_SUFFIX),
        ])),
        budget,
    ))
}

async fn media_fields(
    media: JsonValue,
    budget: Arc<dyn SourceBudget>,
) -> io::Result<(TextSource, JsonSource)> {
    let [mime, reference] = schema(&media.source, ["mimeType", "ref"], budget).await?;
    Ok((required(mime)?.text()?, required(reference)?.source))
}
struct TextPieces([TextSource; 5]);
struct TextPiecesCursor {
    parts: [TextSource; 5],
    at: usize,
}
impl RecipeSource<TextSource> for TextPieces {
    fn len(&self) -> usize {
        5
    }
    fn open(&self, start: usize) -> Box<dyn RecipeCursor<TextSource>> {
        Box::new(TextPiecesCursor {
            parts: self.0.clone(),
            at: start,
        })
    }
}
impl RecipeCursor<TextSource> for TextPiecesCursor {
    fn next(&mut self) -> NextRecipe<'_, TextSource> {
        Box::pin(async move {
            let value = self.parts.get(self.at).cloned();
            self.at += usize::from(value.is_some());
            Ok(value)
        })
    }
}

fn object_field(first: bool, key: SourceBytes, value: JsonSource, stable: bool) -> SourceBytes {
    joined([
        literal(if first { b"{" } else { b"," }),
        key,
        literal(b":"),
        child(value, Mode::Json(stable)),
    ])
}

async fn indexed_field(
    cursor: &mut ObjectCursor,
) -> io::Result<Option<(JsonFieldSpans, Option<u32>)>> {
    let mut key = [0u8; 10];
    let mut length = 0;
    let field = cursor
        .next_spans_with_key(|text| {
            if let Some(slot) = key.get_mut(length..length + text.len()) {
                slot.copy_from_slice(text.as_bytes());
            }
            length += text.len();
        })
        .await?;
    let index = key
        .get(..length)
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .and_then(index);
    Ok(field.map(|field| (field, index)))
}

const INDEX_RECORD: usize = 20;
const INDEX_CHUNK: usize = 512;
type IndexedField = (u32, u64, u64);

fn index_record(record: &[u8]) -> IndexedField {
    (
        u32::from_le_bytes(record[..4].try_into().expect("array index")),
        read(record, 4),
        read(record, 12),
    )
}

struct EcmaFields {
    source: JsonSource,
    indices: Vec<ChargedBuffer>,
    order: BinaryHeap<Reverse<(IndexedField, usize, usize)>>,
    ordinary: Option<ObjectCursor>,
    ordered: bool,
}

impl EcmaFields {
    async fn open(source: JsonSource, budget: Arc<dyn SourceBudget>) -> io::Result<Self> {
        let mut cursor = ObjectCursor::open(source.clone(), budget.clone()).await?;
        let mut previous = None;
        let ordered = loop {
            let Some((_, index)) = indexed_field(&mut cursor).await? else {
                break true;
            };
            if index.is_some_and(|index| previous.is_some_and(|prev| index <= prev)) {
                break false;
            }
            previous = Some(index.unwrap_or(u32::MAX));
        };
        drop(cursor);
        if ordered {
            return Ok(Self {
                ordinary: Some(ObjectCursor::open(source.clone(), budget).await?),
                source,
                indices: Vec::new(),
                order: BinaryHeap::new(),
                ordered,
            });
        }
        let mut cursor = ObjectCursor::open(source.clone(), budget.clone()).await?;
        let mut indices: Vec<ChargedBuffer> = Vec::new();
        let mut count = 0usize;
        while let Some((field, index)) = indexed_field(&mut cursor).await? {
            let Some(index) = index else { continue };
            if count.is_multiple_of(INDEX_CHUNK) {
                let mut chunk = budget.allocate(INDEX_CHUNK * INDEX_RECORD).await?;
                chunk.limit(INDEX_CHUNK * INDEX_RECORD);
                indices.push(chunk);
            }
            let chunk = indices.last_mut().expect("index chunk");
            let start = (count % INDEX_CHUNK) * INDEX_RECORD;
            let record = &mut chunk.as_mut()[start..start + INDEX_RECORD];
            record[..4].copy_from_slice(&index.to_le_bytes());
            record[4..12].copy_from_slice(&field.value_range.start.to_le_bytes());
            record[12..].copy_from_slice(&field.value_range.end.to_le_bytes());
            count += 1;
        }
        if !count.is_multiple_of(INDEX_CHUNK) {
            indices
                .last_mut()
                .expect("index chunk")
                .limit(count % INDEX_CHUNK * INDEX_RECORD);
        }
        let mut order = BinaryHeap::new();
        for (chunk, buffer) in indices.iter_mut().enumerate() {
            let records = buffer.as_mut().as_chunks_mut::<INDEX_RECORD>().0;
            records.sort_unstable_by_key(|record| index_record(record));
            order.push(Reverse((index_record(&records[0]), chunk, 0)));
        }
        Ok(Self {
            source,
            indices,
            order,
            ordinary: None,
            ordered,
        })
    }

    async fn next(
        &mut self,
        budget: Arc<dyn SourceBudget>,
    ) -> io::Result<Option<(SourceBytes, JsonSource)>> {
        if let Some(Reverse(((index, start, end), chunk, at))) = self.order.pop() {
            let records = self.indices[chunk].as_ref().as_chunks::<INDEX_RECORD>().0;
            if let Some(next) = records.get(at + 1) {
                self.order
                    .push(Reverse((index_record(next), chunk, at + 1)));
            }
            let key = SourceBytes::Inline(Bytes::from(format!("\"{index}\"")));
            return Ok(Some((
                key,
                JsonSource::new(self.source.bytes().slice(start..end)?),
            )));
        }
        if self.ordinary.is_none() {
            self.indices.clear();
            self.ordinary = Some(ObjectCursor::open(self.source.clone(), budget.clone()).await?);
        }
        let ordinary = self.ordinary.as_mut().expect("open object");
        let field = if self.ordered {
            ordinary.next_spans().await?
        } else {
            loop {
                match indexed_field(ordinary).await? {
                    Some((_, Some(_))) => {}
                    field => break field.map(|(spans, _)| spans),
                }
            }
        };
        field
            .map(|field| {
                let key = TextSource::new(
                    ordinary.short_token(field.key_range)?,
                    TextEncoding::JsonString,
                );
                Ok((
                    text::json_string(key, budget).into_bytes(),
                    JsonSource::new(ordinary.short_token(field.value_range)?),
                ))
            })
            .transpose()
    }
}

// The identity codec needs every key for its UTF-16 sort.
const RECORD: usize = 56;
struct Directory {
    source: JsonSource,
    records: ChargedBuffer,
}
impl Directory {
    async fn open(source: JsonSource, budget: Arc<dyn SourceBudget>) -> io::Result<Self> {
        let mut cursor = ObjectCursor::open(source.clone(), budget.clone()).await?;
        let (mut count, mut key_bytes) = (0usize, 0usize);
        while cursor
            .next_spans_with_key(|decoded| key_bytes += decoded.len())
            .await?
            .is_some()
        {
            count += 1;
        }
        drop(cursor);
        let mut records = budget
            .allocate(
                count
                    .checked_mul(RECORD)
                    .ok_or_else(|| invalid("archive directory overflow"))?,
            )
            .await?;
        records.limit(count * RECORD);
        let mut keys = budget.allocate(key_bytes).await?;
        let mut cursor = ObjectCursor::open(source.clone(), budget).await?;
        let mut end = 0;
        for (at, record) in records
            .as_mut()
            .as_chunks_mut::<RECORD>()
            .0
            .iter_mut()
            .enumerate()
        {
            let start = end;
            let spans = cursor
                .next_spans_with_key(|decoded| {
                    keys.as_mut()[end..end + decoded.len()].copy_from_slice(decoded.as_bytes());
                    end += decoded.len();
                })
                .await?
                .ok_or_else(|| invalid("archive directory changed during read"))?;
            for (slot, value) in record.as_chunks_mut::<8>().0.iter_mut().zip([
                start as u64,
                end as u64,
                spans.key_range.start,
                spans.key_range.end,
                spans.value_range.start,
                spans.value_range.end,
                at as u64,
            ]) {
                slot.copy_from_slice(&value.to_le_bytes());
            }
        }
        drop(cursor);
        sort_fields(records.as_mut().as_chunks_mut::<RECORD>().0, keys.as_ref()).await;
        Ok(Self { source, records })
    }
    fn len(&self) -> usize {
        self.records.as_ref().len() / RECORD
    }
    fn field(&self, at: usize) -> io::Result<(TextSource, JsonSource)> {
        let record = &self.records.as_ref()[at * RECORD..(at + 1) * RECORD];
        let key = self.source.bytes().slice(range(record, 16))?;
        let value = self.source.bytes().slice(range(record, 32))?;
        Ok((
            TextSource::new(key, TextEncoding::JsonString),
            JsonSource::new(value),
        ))
    }
}
fn read(record: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(record[at..at + 8].try_into().expect("fixed archive record"))
}
fn range(record: &[u8], at: usize) -> Range<u64> {
    read(record, at)..read(record, at + 8)
}
fn key<'a>(keys: &'a [u8], record: &[u8]) -> &'a str {
    std::str::from_utf8(&keys[read(record, 0) as usize..read(record, 8) as usize])
        .expect("decoded JSON key")
}

// In-place heapsort needs no second field directory or uncharged sort scratch.
// Cooperate during wide objects and long common key prefixes, rather than
// monopolizing the caller's async executor for an entire comparison/sort.
async fn sort_fields(records: &mut [[u8; RECORD]], keys: &[u8]) {
    let length = records.len();
    for root in (0..length / 2).rev() {
        sift(records, keys, root, length).await;
        cooperate().await;
    }
    for end in (1..records.len()).rev() {
        records.swap(0, end);
        sift(records, keys, 0, end).await;
        cooperate().await;
    }
}
async fn sift(records: &mut [[u8; RECORD]], keys: &[u8], mut root: usize, end: usize) {
    while let Some(left) = root
        .checked_mul(2)
        .and_then(|root| root.checked_add(1))
        .filter(|left| *left < end)
    {
        let mut child = left;
        if left + 1 < end
            && compare(keys, &records[left], &records[left + 1])
                .await
                .is_lt()
        {
            child += 1;
        }
        if !compare(keys, &records[root], &records[child]).await.is_lt() {
            break;
        }
        records.swap(root, child);
        root = child;
    }
}
async fn compare(keys: &[u8], a: &[u8], b: &[u8]) -> std::cmp::Ordering {
    let a_key = key(keys, a);
    let b_key = key(keys, b);
    let order = if let Some(order) = key_prefix_order(a_key, b_key, true) {
        order
    } else {
        let mut a_units = key_units(a_key);
        let mut b_units = key_units(b_key);
        let mut compared = 0;
        loop {
            let a = a_units.next();
            let b = b_units.next();
            let order = a.cmp(&b);
            if !order.is_eq() || a.is_none() {
                break order;
            }
            compared += 1;
            if compared == 2048 {
                compared = 0;
                cooperate().await;
            }
        }
    };
    order.then_with(|| read(a, 48).cmp(&read(b, 48)))
}
async fn cooperate() {
    let mut yielded = false;
    std::future::poll_fn(|cx| {
        if yielded {
            std::task::Poll::Ready(())
        } else {
            yielded = true;
            cx.waker().wake_by_ref();
            std::task::Poll::Pending
        }
    })
    .await
}
