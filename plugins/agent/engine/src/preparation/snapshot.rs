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

//! Immutable final logical recipes, persisted and restored without flattening.
use super::PreparationIo;
use crate::{
    RunError,
    history::{
        canonical_prompt::{self, Builder, Layout, MediaCapture, RestoredMediaEntry},
        capture_arena::CaptureArena,
        preparation::RequestPreparation,
    },
    prepared_prompt::PreparedPrompt,
};
use maka_agent_facts::{
    durable::{ContentRef, RunId},
    model::prompt_source::source::{
        ChargedBuffer, MessageMetadata, MessageRecipe, MessageSource, NextRecipe, RecipeCursor,
        RecipeSource, SourceBytes,
    },
};
use maka_agent_state::{
    ContentBlob, ImmutableContentBody,
    session_history::{CONTENT_READ_BATCH_SIZE, HistoryCut, SessionHistory},
};
use maka_event_log::StoreError;
use maka_model::{DirectoryLease, ModelPreparationResources, prompt::Prompt};
use sha2::{Digest, Sha256};
use std::{
    future::Future,
    io::{self, Read, Write},
    pin::Pin,
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;

// Prompts grow by appending, so consecutive steps share every full chunk and store only the
// last one anew. On a trial database 32 KiB stored about half of what 128 KiB did; 16 KiB
// saved little more while doubling the chunk list each step carries.
const CHUNK_BYTES: usize = 32 * 1024;

pub type FrozenPromptCleanup = Pin<Box<dyn Future<Output = Result<(), RunError>> + Send + 'static>>;

pub struct FrozenPrompt {
    reference: ContentRef,
    chunks: Vec<ContentBlob>,
    media: Vec<ContentBlob>,
    pub layout: Layout,
    cleanup: FrozenPromptCleanup,
}
impl FrozenPrompt {
    pub fn into_parts(
        self,
    ) -> (
        ContentRef,
        Vec<ContentBlob>,
        Vec<ContentBlob>,
        Layout,
        FrozenPromptCleanup,
    ) {
        (
            self.reference,
            self.chunks,
            self.media,
            self.layout,
            self.cleanup,
        )
    }
}

struct Staging {
    preparation: Arc<RequestPreparation>,
    directory: DirectoryLease,
    resident_bytes: usize,
}
async fn staging(
    resources: &ModelPreparationResources,
    extra_directory_bytes: usize,
    cancellation: &CancellationToken,
) -> Result<Staging, RunError> {
    let metadata = 2 * CaptureArena::metadata_bytes()
        + RequestPreparation::metadata_bytes()
        + std::mem::size_of::<ArenaBody>()
        + std::mem::size_of::<ArenaReader<'static>>()
        + 4 * std::mem::size_of::<usize>();
    let resident_bytes = metadata
        .checked_add(Builder::resident_bytes())
        .and_then(|bytes| bytes.checked_add(extra_directory_bytes))
        .ok_or_else(overflow)?;
    let staged = tokio::select! {
        biased;
        _=cancellation.cancelled()=>return Err(RunError::Cancelled),
        staged=resources.reserve_staging(resident_bytes)=>staged?,
    };
    let preparation = RequestPreparation::new(staged);
    let directory = preparation.plan_directory(metadata)?;
    Ok(Staging {
        preparation,
        directory,
        resident_bytes,
    })
}

pub async fn snapshot_prompt(
    io: PreparationIo,
    resources: ModelPreparationResources,
    prompt: &Prompt,
    cancellation: &CancellationToken,
) -> Result<FrozenPrompt, RunError> {
    let source = prompt.recipes().ok_or_else(|| {
        RunError::Internal("snapshot requires final source-backed prompt recipes".into())
    })?;
    let staging = staging(&resources, 0, cancellation).await?;
    let resident = CaptureArena::reserve_prefix(&staging.preparation, &resources)?;
    let arena = CaptureArena::new(io.clone(), resident).await?;
    let media_capture =
        MediaCapture::new(io.clone(), resources.clone(), staging.preparation.clone());
    let result = async {
        let mut builder = Builder::new_external_media(
            arena.clone(),
            media_capture.clone(),
            resources.clone(),
            staging.preparation.clone(),
            cancellation.clone(),
        )?;
        let mut cursor = source.open(0);
        while let Some(message) = cursor.next().await? {
            check(cancellation)?;
            builder
                .append_recipe(&message, Some(source.as_ref()))
                .await?;
        }
        let captured = builder.finish_captured().await?;
        let (released, done) = tokio::sync::oneshot::channel();
        let cleanup_arena = arena.clone();
        let cleanup_media_arena = captured.media_arena.clone();
        let cleanup_preparation = staging.preparation.clone();
        let cleanup: FrozenPromptCleanup = Box::pin(async move {
            let released = done.await;
            let closed_main = cleanup_arena.close().await;
            let closed_media = match cleanup_media_arena {
                Some(media) => media.close().await,
                None => Ok(()),
            };
            drop(cleanup_preparation);
            closed_main.map_err(RunError::PreparationCleanup)?;
            closed_media.map_err(RunError::PreparationCleanup)?;
            released.map_err(|_| {
                RunError::Internal("frozen prompt body release signal was lost".into())
            })
        });
        let body = Arc::new(ArenaBody {
            arena: arena.clone(),
            media_arena: captured.media_arena,
            access: Mutex::new(()),
            _directory: staging.directory,
            _source: captured.bytes,
            released: Some(released),
        });
        freeze_arena(
            body,
            captured.layout,
            captured.media_entries,
            cleanup,
            &resources,
            cancellation,
        )
        .await
    }
    .await;
    let media_arena = media_capture.current_arena();
    close_failed_arenas(&arena, media_arena.as_ref(), result).await
}

/// A sealed canonical directory over the same arena(s) used by the live request.
pub struct SharedSnapshot {
    layout: Layout,
    arena: CaptureArena,
    media_arena: Option<CaptureArena>,
    media_entries: Vec<canonical_prompt::ExternalMediaEntry>,
}

impl SharedSnapshot {
    pub(crate) fn new(
        layout: Layout,
        arena: CaptureArena,
        media_arena: Option<CaptureArena>,
        media_entries: Vec<canonical_prompt::ExternalMediaEntry>,
    ) -> Self {
        Self {
            layout,
            arena,
            media_arena,
            media_entries,
        }
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    pub async fn prefix_identity(&self, messages: usize) -> Result<Option<String>, RunError> {
        Ok(self.layout.prefix_identity(&self.arena, messages).await?)
    }

    pub async fn prepare_chat_wire(
        &self,
        prompt: &mut PreparedPrompt,
        settings: &super::PromptSettings<'_>,
        tools: &[Arc<maka_model::ToolDefinition>],
        prior: Option<maka_model::ChatWirePrefix>,
        cancellation: &CancellationToken,
    ) -> Result<Option<maka_model::ChatWirePrefix>, RunError> {
        prompt
            .prepare_chat_prefix(settings, tools, prior, 0, cancellation)
            .await
    }

    pub async fn prepare_chat_wire_with_ephemeral_tail(
        &self,
        prompt: &mut PreparedPrompt,
        settings: &super::PromptSettings<'_>,
        tools: &[Arc<maka_model::ToolDefinition>],
        prior: Option<maka_model::ChatWirePrefix>,
        ephemeral_tail_messages: usize,
        cancellation: &CancellationToken,
    ) -> Result<Option<maka_model::ChatWirePrefix>, RunError> {
        prompt
            .prepare_chat_prefix(
                settings,
                tools,
                prior,
                ephemeral_tail_messages,
                cancellation,
            )
            .await
    }

    pub async fn freeze(
        self,
        resources: &ModelPreparationResources,
        cancellation: &CancellationToken,
    ) -> Result<FrozenPrompt, RunError> {
        check(cancellation)?;
        let chunk_bytes = std::mem::size_of::<ContentBlob>()
            + std::mem::size_of::<ArenaChunk>()
            + 2 * std::mem::size_of::<usize>()
            + "sha256:".len()
            + 64;
        let metadata = chunk_count(&self.layout)?
            .checked_add(self.media_entries.len())
            .and_then(|blobs| blobs.checked_mul(chunk_bytes))
            .and_then(|bytes| {
                bytes.checked_add(
                    std::mem::size_of::<ArenaBody>() + std::mem::size_of::<ArenaReader<'static>>(),
                )
            })
            .ok_or_else(overflow)?;
        // Wire compilation already promoted the live request. Publication has its
        // own short-lived staging charge for the chunk directory.
        let staged = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(RunError::Cancelled),
            staged = resources.reserve_staging(metadata) => staged?,
        };
        let directory = staged.directory(metadata)?;
        let source = self.arena.pending(0..self.layout.byte_len);
        let body = Arc::new(ArenaBody {
            arena: self.arena,
            media_arena: self.media_arena,
            access: Mutex::new(()),
            _directory: directory,
            _source: source,
            released: None,
        });
        // Publication owns the chunk leases. The dispatch prompt owns explicit
        // closure after publication, including its upload cleanup.
        freeze_arena(
            body,
            self.layout,
            self.media_entries,
            Box::pin(async { Ok(()) }),
            resources,
            cancellation,
        )
        .await
    }
}

async fn freeze_arena(
    body: Arc<ArenaBody>,
    layout: Layout,
    media_entries: Vec<canonical_prompt::ExternalMediaEntry>,
    cleanup: FrozenPromptCleanup,
    resources: &ModelPreparationResources,
    cancellation: &CancellationToken,
) -> Result<FrozenPrompt, RunError> {
    let work = tokio::select! {
        biased;
        _=cancellation.cancelled()=>return Err(RunError::Cancelled),
        work=resources.acquire_work()=>work?,
    };
    let budget = work.budget();
    let mut reader = body._source.open(budget.clone());
    let mut buffer = budget.allocate(32 * 1024).await?;
    let mut hash = Sha256::new();
    let mut bytes = 0u64;
    let mut chunks = Vec::with_capacity(chunk_count(&layout)?);
    let mut start = 0;
    let mut push_chunk = |hash: Sha256, bytes: usize| -> Result<(), RunError> {
        let bytes = bytes as u64;
        let end = start + bytes;
        let data = ArenaChunk {
            body: body.clone(),
            start,
            end,
            media: false,
        };
        start = end;
        let reference = ContentRef {
            digest: format!("sha256:{}", hex::encode(hash.finalize())),
            bytes,
        };
        chunks.push(ContentBlob::prepared(reference, Arc::new(data))?);
        Ok(())
    };
    let mut chunk_bytes = 0;
    let mut chunk_hash = Sha256::new();
    loop {
        check(cancellation)?;
        let read = reader.read_chunk(buffer).await?;
        let mut input = &read.buffer.as_ref()[..read.bytes_read];
        hash.update(input);
        while !input.is_empty() {
            let size = input.len().min(CHUNK_BYTES - chunk_bytes);
            let (head, tail) = input.split_at(size);
            chunk_hash.update(head);
            chunk_bytes += size;
            if chunk_bytes == CHUNK_BYTES {
                push_chunk(std::mem::take(&mut chunk_hash), chunk_bytes)?;
                chunk_bytes = 0;
            }
            input = tail;
        }
        bytes = bytes
            .checked_add(read.bytes_read as u64)
            .ok_or_else(overflow)?;
        buffer = read.buffer;
        if read.eof {
            break;
        }
        if read.bytes_read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "frozen prompt source made no progress",
            )
            .into());
        }
    }
    if bytes != layout.byte_len {
        return Err(invalid("frozen prompt length changed").into());
    }
    let reference = ContentRef {
        digest: format!("sha256:{}", hex::encode(hash.finalize())),
        bytes,
    };
    if chunk_bytes != 0 || bytes == 0 {
        push_chunk(chunk_hash, chunk_bytes)?;
    }
    let media = media_entries
        .into_iter()
        .map(|entry| {
            let data = ArenaChunk {
                body: body.clone(),
                start: entry.range.start,
                end: entry.range.end,
                media: true,
            };
            ContentBlob::prepared(entry.reference, Arc::new(data))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(FrozenPrompt {
        reference,
        chunks,
        media,
        layout,
        cleanup,
    })
}

fn chunk_count(layout: &Layout) -> io::Result<usize> {
    usize::try_from(layout.byte_len.div_ceil(CHUNK_BYTES as u64).max(1)).map_err(|_| overflow())
}

pub enum ContentSource<'a> {
    Live {
        history: &'a SessionHistory,
        cut: &'a HistoryCut,
    },
    Snapshot(&'a maka_agent_state::session_history::snapshot::Snapshot),
}

impl ContentSource<'_> {
    async fn with_content<T: Send + 'static>(
        &self,
        run: RunId,
        reference: &ContentRef,
        consume: impl FnOnce(&mut dyn Read) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        match self {
            Self::Live { history, cut } => history.with_content(cut, run, reference, consume).await,
            Self::Snapshot(snapshot) => snapshot.with_content(run, reference, consume).await,
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Restoration requires the original history cut, content identity, chunks, media refs, layout, I/O owner and cancellation as independent inputs"
)]
pub async fn restore_prompt(
    io: PreparationIo,
    resources: ModelPreparationResources,
    history: &SessionHistory,
    cut: &HistoryCut,
    run: RunId,
    reference: &ContentRef,
    chunks: &[ContentRef],
    media: &[ContentRef],
    layout: &Layout,
    cancellation: &CancellationToken,
) -> Result<PreparedPrompt, RunError> {
    restore_prompt_from(
        io,
        resources,
        ContentSource::Live { history, cut },
        run,
        reference,
        chunks,
        media,
        layout,
        cancellation,
    )
    .await
}

#[expect(
    clippy::too_many_arguments,
    reason = "Restore preserves the original logical and stored content identities"
)]
pub async fn restore_prompt_from(
    io: PreparationIo,
    resources: ModelPreparationResources,
    source: ContentSource<'_>,
    run: RunId,
    reference: &ContentRef,
    chunks: &[ContentRef],
    media: &[ContentRef],
    layout: &Layout,
    cancellation: &CancellationToken,
) -> Result<PreparedPrompt, RunError> {
    reference
        .validate()
        .map_err(|reason| RunError::InvalidInput(reason.into()))?;
    if reference.bytes != layout.byte_len {
        return Err(RunError::InvalidInput(
            "frozen prompt manifest length differs from its content".into(),
        ));
    }
    match layout.version {
        2 if !media.is_empty() => {
            return Err(RunError::InvalidInput(
                "legacy v2 frozen prompt cannot carry external media references".into(),
            ));
        }
        2 | 3 => {}
        _ => {
            return Err(RunError::InvalidInput(
                "unsupported frozen prompt layout version".into(),
            ));
        }
    }
    let media_directory_bytes = media
        .len()
        .checked_mul(std::mem::size_of::<RestoredMediaEntry>())
        .ok_or_else(overflow)?;
    let staging = staging(&resources, media_directory_bytes, cancellation).await?;
    let media_directory = staging.preparation.plan_directory(media_directory_bytes)?;
    let mut expected_media = Vec::with_capacity(media.len());
    for part in media {
        part.validate()
            .map_err(|reason| RunError::InvalidInput(reason.into()))?;
        expected_media.push((decode_sha256_ref(&part.digest)?, part.bytes));
    }
    let resident = CaptureArena::reserve_prefix(&staging.preparation, &resources)?;
    let arena = CaptureArena::new(io, resident).await?;
    let result = async {
        let work = tokio::select! {
            biased;
            _=cancellation.cancelled()=>return Err(RunError::Cancelled),
            work=resources.acquire_work()=>work?,
        };
        let budget = work.budget();
        let buffer = budget.allocate(32 * 1024).await?;
        let mut buffer = transfer_prompt(
            &source,
            run,
            reference,
            chunks,
            buffer,
            &arena,
            cancellation,
        )
        .await?;
        // Validate every record's media slot, digest, length, and exact coverage BEFORE
        // copying external media blobs into the arena or returning PreparedPrompt.
        canonical_prompt::validate_external_media_directory(
            &arena,
            layout,
            &expected_media,
            cancellation,
        )
        .await?;
        let mut restored_media = Vec::with_capacity(media.len());
        for (part, &(expected_digest, expected)) in media.iter().zip(expected_media.iter()) {
            check(cancellation)?;
            let start = arena.position().await?;
            let copy_arena = arena.clone();
            let copy_cancellation = cancellation.clone();
            let mut media_hash = Sha256::new();
            let consume = move |reader: &mut dyn Read| {
                Ok(copy_arena
                    .with_writer_sync(|writer| {
                        copy_content(
                            reader,
                            writer,
                            &mut buffer,
                            expected,
                            &mut media_hash,
                            &copy_cancellation,
                        )
                    })
                    .map(|()| (buffer, media_hash)))
            };
            let copied = source.with_content(run, part, consume).await?;
            let (next_buffer, next_hash) = copied.map_err(RunError::preparation)?;
            buffer = next_buffer;
            let actual_digest: [u8; 32] = next_hash.finalize().into();
            if actual_digest != expected_digest {
                return Err(invalid(
                    "frozen prompt media content digest differs from its reference",
                )
                .into());
            }
            let end = start.checked_add(expected).ok_or_else(overflow)?;
            restored_media.push(RestoredMediaEntry {
                digest: actual_digest,
                range: start..end,
            });
        }
        drop(buffer);
        drop((budget, work));
        check(cancellation)?;
        let source_directory = staging
            .preparation
            .plan_directory(Builder::resident_bytes())?;
        let body = canonical_prompt::restore(
            arena.clone(),
            resources.clone(),
            layout.clone(),
            restored_media.into(),
        )
        .await?;
        let source = body
            .recipes()
            .cloned()
            .ok_or_else(|| RunError::Internal("restored prompt lacks source recipes".into()))?;
        let source = ChargedSource {
            source,
            owner: Arc::new((staging.directory, source_directory, media_directory)),
        };
        let body = Prompt::from_recipes(
            Arc::new(source),
            body.identity().to_owned(),
            body.len(),
            body.breakdown().clone(),
        );
        let resident_bytes = staging
            .resident_bytes
            .checked_add(arena.resident_capacity().await?)
            .ok_or_else(overflow)?;
        let prompt = PreparedPrompt::from_canonical(
            body,
            arena.clone(),
            None,
            resources,
            staging.preparation,
            resident_bytes,
        );
        Ok(prompt)
    }
    .await;
    close_failed(&arena, result).await
}

async fn transfer_prompt(
    source: &ContentSource<'_>,
    run: RunId,
    reference: &ContentRef,
    chunks: &[ContentRef],
    buffer: ChargedBuffer,
    arena: &CaptureArena,
    cancellation: &CancellationToken,
) -> Result<ChargedBuffer, RunError> {
    let mut state = (buffer, Sha256::new());
    let mut bytes = 0u64;
    let parts = if chunks.is_empty() {
        std::slice::from_ref(reference)
    } else {
        chunks
    };
    let batch_size = match source {
        ContentSource::Live { .. } => CONTENT_READ_BATCH_SIZE,
        ContentSource::Snapshot(_) => 1,
    };
    for batch in parts.chunks(batch_size) {
        check(cancellation)?;
        for part in batch {
            bytes = bytes.checked_add(part.bytes).ok_or_else(overflow)?;
            if bytes > reference.bytes {
                return Err(invalid("frozen prompt chunks exceed the original length").into());
            }
        }
        let arena = arena.clone();
        let cancellation = cancellation.clone();
        let consume =
            move |(buffer, hash): &mut (ChargedBuffer, Sha256), expected, reader: &mut dyn Read| {
                arena.with_writer_sync(|writer| {
                    copy_content(reader, writer, buffer, expected, hash, &cancellation)
                })
            };
        let copied = match source {
            ContentSource::Live { history, cut } if batch.len() > 1 => {
                history
                    .with_content_batch(cut, run, batch, state, move |state, part, reader| {
                        consume(state, part.bytes, reader)
                    })
                    .await?
            }
            _ => {
                let part = &batch[0];
                let expected = part.bytes;
                source
                    .with_content(run, part, move |reader| {
                        Ok(consume(&mut state, expected, reader).map(|()| state))
                    })
                    .await?
            }
        };
        state = copied.map_err(RunError::preparation)?;
    }
    let (buffer, hash) = state;
    if bytes != reference.bytes
        || format!("sha256:{}", hex::encode(hash.finalize())) != reference.digest
    {
        return Err(
            invalid("frozen prompt content digest or length differs from its reference").into(),
        );
    }
    Ok(buffer)
}

fn copy_content(
    reader: &mut dyn Read,
    writer: &mut dyn Write,
    buffer: &mut ChargedBuffer,
    expected: u64,
    hash: &mut Sha256,
    cancellation: &CancellationToken,
) -> io::Result<()> {
    let mut bytes = 0u64;
    loop {
        if cancellation.is_cancelled() {
            return Err(crate::preparation_cancelled(
                "frozen prompt restore cancelled",
            ));
        }
        let count = reader.read(buffer.as_mut())?;
        if count == 0 {
            break;
        }
        bytes = bytes.checked_add(count as u64).ok_or_else(overflow)?;
        if bytes > expected {
            return Err(invalid("frozen prompt exceeds its content reference"));
        }
        let chunk = &buffer.as_ref()[..count];
        hash.update(chunk);
        writer.write_all(chunk)?;
    }
    if bytes != expected {
        return Err(invalid(
            "frozen prompt chunk differs from its stored length",
        ));
    }
    Ok(())
}

fn decode_sha256_ref(digest: &str) -> io::Result<[u8; 32]> {
    let hex_part = digest
        .strip_prefix("sha256:")
        .ok_or_else(|| invalid("invalid sha256 content reference prefix"))?;
    let mut bytes = [0u8; 32];
    hex::decode_to_slice(hex_part, &mut bytes)
        .map_err(|_| invalid("invalid sha256 content reference digest"))?;
    Ok(bytes)
}

struct ArenaBody {
    arena: CaptureArena,
    media_arena: Option<CaptureArena>,
    access: Mutex<()>,
    _directory: DirectoryLease,
    _source: SourceBytes,
    released: Option<tokio::sync::oneshot::Sender<()>>,
}
impl Drop for ArenaBody {
    fn drop(&mut self) {
        // Borrowed readers cannot outlive this final content owner. CAS hits,
        // which need no reader at all, follow this same release boundary.
        if let Some(released) = self.released.take() {
            let _ = released.send(());
        }
    }
}
struct ArenaChunk {
    body: Arc<ArenaBody>,
    start: u64,
    end: u64,
    media: bool,
}
impl ImmutableContentBody for ArenaChunk {
    fn reader(&self) -> io::Result<Box<dyn Read + Send + '_>> {
        Ok(Box::new(ArenaReader {
            body: &self.body,
            position: self.start,
            end: self.end,
            media: self.media,
        }))
    }
}
struct ArenaReader<'a> {
    body: &'a ArenaBody,
    position: u64,
    end: u64,
    media: bool,
}
impl Read for ArenaReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = (self.end - self.position).min(buffer.len() as u64) as usize;
        if count == 0 {
            return Ok(0);
        }
        let _access = self
            .body
            .access
            .lock()
            .map_err(|_| io::Error::other("frozen prompt reader lock poisoned"))?;
        let target = if self.media {
            self.body
                .media_arena
                .as_ref()
                .ok_or_else(|| invalid("missing frozen prompt media arena"))?
        } else {
            &self.body.arena
        };
        target
            .with_writer_sync(|writer| writer.read_exact_at(self.position, &mut buffer[..count]))?;
        self.position += count as u64;
        Ok(count)
    }
}

fn check(cancellation: &CancellationToken) -> Result<(), RunError> {
    if cancellation.is_cancelled() {
        Err(RunError::Cancelled)
    } else {
        Ok(())
    }
}
fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}
fn overflow() -> io::Error {
    io::Error::other("frozen prompt size overflow")
}
async fn close_failed<T>(arena: &CaptureArena, result: Result<T, RunError>) -> Result<T, RunError> {
    close_failed_arenas(arena, None, result).await
}
async fn close_failed_arenas<T>(
    arena: &CaptureArena,
    media_arena: Option<&CaptureArena>,
    result: Result<T, RunError>,
) -> Result<T, RunError> {
    match result {
        Ok(value) => Ok(value),
        Err(preparation) => {
            let main_close = arena.close().await;
            let media_close = match media_arena {
                Some(media) => media.close().await,
                None => Ok(()),
            };
            match main_close.and(media_close) {
                Ok(()) => Err(preparation),
                Err(cleanup) => Err(RunError::PreparationCleanup(io::Error::other(
                    CleanupError {
                        preparation,
                        cleanup,
                    },
                ))),
            }
        }
    }
}
#[derive(Debug)]
struct CleanupError {
    preparation: RunError,
    cleanup: io::Error,
}
impl std::fmt::Display for CleanupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}; closing frozen prompt also failed: {}",
            self.preparation, self.cleanup
        )
    }
}
impl std::error::Error for CleanupError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.cleanup)
    }
}

struct ChargedSource {
    source: Arc<dyn MessageSource>,
    owner: Arc<(DirectoryLease, DirectoryLease, DirectoryLease)>,
}
impl RecipeSource<MessageRecipe> for ChargedSource {
    fn len(&self) -> usize {
        self.source.len()
    }
    fn open(&self, start: usize) -> Box<dyn RecipeCursor<MessageRecipe>> {
        Box::new(ChargedCursor {
            cursor: self.source.open(start),
            _owner: self.owner.clone(),
        })
    }
}
impl MessageSource for ChargedSource {
    fn open_metadata(&self, start: usize) -> Box<dyn RecipeCursor<MessageMetadata>> {
        Box::new(ChargedCursor {
            cursor: self.source.open_metadata(start),
            _owner: self.owner.clone(),
        })
    }
}
struct ChargedCursor<T> {
    cursor: Box<dyn RecipeCursor<T>>,
    _owner: Arc<(DirectoryLease, DirectoryLease, DirectoryLease)>,
}
impl<T: Send + 'static> RecipeCursor<T> for ChargedCursor<T> {
    fn next(&mut self) -> NextRecipe<'_, T> {
        self.cursor.next()
    }
}
