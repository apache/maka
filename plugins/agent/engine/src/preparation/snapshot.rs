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
    let media_capture = MediaCapture::new(io.clone(), staging.preparation.clone());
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
            builder.append_recipe(&message).await?;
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

/// A sealed, text-only directory over the same arena used by the live request.
pub struct SharedSnapshot {
    layout: Layout,
    arena: CaptureArena,
}

impl SharedSnapshot {
    pub(crate) fn new(layout: Layout, arena: CaptureArena) -> Self {
        Self { layout, arena }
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
            .prepare_chat_prefix(settings, tools, prior, cancellation)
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
            .checked_mul(chunk_bytes)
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
            media_arena: None,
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
            Vec::new(),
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

pub async fn verify_prompt_content(
    resources: &ModelPreparationResources,
    source: ContentSource<'_>,
    run: RunId,
    reference: &ContentRef,
    chunks: &[ContentRef],
    cancellation: &CancellationToken,
) -> Result<(), RunError> {
    reference
        .validate()
        .map_err(|reason| RunError::InvalidInput(reason.into()))?;
    let work = tokio::select! {
        biased;
        _ = cancellation.cancelled() => return Err(RunError::Cancelled),
        work = resources.acquire_work() => work?,
    };
    let buffer = work.budget().allocate(32 * 1024).await?;
    transfer_prompt(&source, run, reference, chunks, buffer, None, cancellation).await?;
    Ok(())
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
            Some(&arena),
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
    arena: Option<&CaptureArena>,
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
        let arena = arena.cloned();
        let cancellation = cancellation.clone();
        let consume =
            move |(buffer, hash): &mut (ChargedBuffer, Sha256), expected, reader: &mut dyn Read| {
                let mut copy = |writer: &mut dyn Write| {
                    copy_content(reader, writer, buffer, expected, hash, &cancellation)
                };
                match &arena {
                    Some(arena) => arena.with_writer_sync(|writer| copy(writer)),
                    None => copy(&mut io::sink()),
                }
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

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use maka_agent_facts::model::prompt_source::source::{
        ByteCursor, ByteSource, ContentRecipe, MediaSource, ReadSource, SourceBudget, TextEncoding,
        TextSource, text,
    };
    use maka_event_log::{
        RootStore,
        root::{RootNamespaces, RootOwner},
    };
    use maka_model::{
        PreparationPolicy,
        prompt::{AssistantPart, ContentPart, FileData, Message, ToolOutput},
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    async fn open_io() -> (
        tempfile::TempDir,
        RootStore,
        maka_event_log::root_store::SessionWorkLease,
        maka_event_log::root_store::WorkEffects,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let namespaces = RootNamespaces {
            ownership: dir.path().join("owners"),
            control: dir.path().join("control"),
        };
        let owner = Arc::new(RootOwner::create(&dir.path().join("root"), &namespaces).unwrap());
        let root = RootStore::open(owner, maka_event_log::ROOT_MIGRATIONS)
            .await
            .unwrap();
        let scope = root
            .create_session("snapshot-test", "fp", &serde_json::json!({}), 1)
            .await
            .unwrap()
            .work_scope(None)
            .await
            .unwrap();
        let (lease, effects) = scope.accept(CancellationToken::new());
        (dir, root, lease, effects)
    }

    async fn read_source_bytes(
        source: &SourceBytes,
        budget: &Arc<dyn SourceBudget>,
    ) -> io::Result<Vec<u8>> {
        let mut cursor = source.open(budget.clone());
        let mut buf = budget.allocate(16 * 1024).await?;
        let mut out = Vec::new();
        loop {
            let read = cursor.read_chunk(buf).await?;
            out.extend_from_slice(&read.buffer.as_ref()[..read.bytes_read]);
            buf = read.buffer;
            if read.eof {
                return Ok(out);
            }
        }
    }

    #[tokio::test]
    async fn spilled_backing_preserves_an_already_published_prefix() {
        let (_dir, root, lease, effects) = open_io().await;
        let resources = ModelPreparationResources::new(PreparationPolicy {
            staging_bytes: 256 * 1024,
            ..PreparationPolicy::default()
        })
        .unwrap();
        let staging = RequestPreparation::new(resources.reserve_staging(0).await.unwrap());
        let resident = CaptureArena::reserve_prefix(&staging, &resources).unwrap();
        let io = PreparationIo::new(&lease.store()).unwrap();
        let arena = CaptureArena::new(io, resident).await.unwrap();
        let prefix = arena
            .with_writer(|w| w.append_bytes(b"published prefix"))
            .await
            .unwrap();
        arena.seal().await.unwrap();
        let first = arena.pending(prefix.clone());
        let suffix = arena
            .with_writer(|w| w.append_bytes(&vec![b'x'; 16 * 1024]))
            .await
            .unwrap();
        assert_eq!(suffix.start, prefix.end);
        arena.seal().await.unwrap();

        let work = resources.acquire_work().await.unwrap();
        let expected = [b"published prefix".as_slice(), &vec![b'x'; 16 * 1024]].concat();
        assert_eq!(
            read_source_bytes(&first, &work.budget()).await.unwrap(),
            b"published prefix"
        );
        assert_eq!(
            read_source_bytes(&arena.pending(0..suffix.end), &work.budget())
                .await
                .unwrap(),
            expected
        );
        drop(first);
        arena.close().await.unwrap();
        drop(arena);
        effects.seal().unwrap();
        effects.settle().await.unwrap();
        lease.finish();
        root.close().await.unwrap();
    }

    #[tokio::test]
    async fn root_revocation_fences_prompt_publication_but_allows_backing_cleanup() {
        let (dir, root, lease, effects) = open_io().await;
        let resources = ModelPreparationResources::new(PreparationPolicy::default()).unwrap();
        let io = PreparationIo::new(&lease.store()).unwrap();
        let staging = RequestPreparation::new(resources.reserve_staging(0).await.unwrap());
        let resident = CaptureArena::reserve_prefix(&staging, &resources).unwrap();
        let arena = CaptureArena::new(io.clone(), resident).await.unwrap();
        let range = arena
            .with_writer(|writer| writer.append_bytes(b"local prompt"))
            .await
            .unwrap();
        arena.seal().await.unwrap();

        let marker = dir
            .path()
            .join("root")
            .join(maka_event_log::root::ROOT_MARKER);
        let renamed = marker.with_extension("removed");
        std::fs::rename(&marker, &renamed).unwrap();
        assert!(CaptureArena::new(io.clone(), None).await.is_err());
        assert!(arena.seal().await.is_err());

        let work = resources.acquire_work().await.unwrap();
        assert_eq!(
            read_source_bytes(&arena.pending(range), &work.budget())
                .await
                .unwrap(),
            b"local prompt",
        );
        arena.close().await.unwrap();
        drop(arena);
        drop(io);
        effects.seal().unwrap();
        effects.settle().await.unwrap();
        lease.finish();
        std::fs::rename(renamed, marker).unwrap();
        root.close().await.unwrap();
    }

    #[tokio::test]
    async fn shared_snapshot_preserves_system_and_tool_history_in_resident_and_backed_arenas() {
        let (_dir, root, lease, effects) = open_io().await;
        let resources = ModelPreparationResources::new(PreparationPolicy {
            staging_bytes: 256 * 1024,
            ..PreparationPolicy::default()
        })
        .unwrap();
        let cancel = CancellationToken::new();
        let io = PreparationIo::new(&lease.store()).unwrap();
        let system_text = Arc::new("Continue \"carefully\".\n工具".to_owned());
        let system = crate::prepared_prompt::OwnedOverlay::system(system_text.clone());

        for (output, stays_resident) in [
            ("small result".into(), true),
            ("payload\n".repeat(8192), false),
        ] {
            let body = [
                Message::user("pinned context"),
                Message::Assistant {
                    content: vec![AssistantPart::ToolCall {
                        tool_call_id: "call-1".into(),
                        tool_name: "lookup".into(),
                        input: serde_json::json!({"key": "雪"}).into(),
                        provider_executed: None,
                        provider_options: None,
                    }],
                    provider_options: None,
                },
                Message::tool("call-1", "lookup", ToolOutput::ErrorText(output)),
            ];
            let preparation = RequestPreparation::new(resources.reserve_staging(0).await.unwrap());
            let resident = CaptureArena::reserve_prefix(&preparation, &resources).unwrap();
            let arena = CaptureArena::new(io.clone(), resident).await.unwrap();
            let mut builder = Builder::new(
                arena.clone(),
                resources.clone(),
                preparation.clone(),
                cancel.clone(),
            )
            .unwrap();
            for (i, message) in body.iter().enumerate() {
                builder.append(message.clone(), i == 0).await.unwrap();
            }
            let (captured, layout) = builder
                .finish_with_system(Some(&system.recipe()))
                .await
                .unwrap();
            assert_eq!(
                arena.resident_capacity().await.unwrap() != 0,
                stays_resident
            );
            let layout = layout.unwrap();
            let mut prompt = PreparedPrompt::from_canonical(
                captured.prompt,
                arena.clone(),
                resources.clone(),
                preparation.clone(),
                captured.resident_bytes,
            );
            prompt
                .initialize_overlays(Some(system_text.clone()), false, None)
                .await
                .unwrap();
            let (_, legacy_chunks, legacy_media, legacy_layout, legacy_cleanup) =
                snapshot_prompt(io.clone(), resources.clone(), &prompt.model(), &cancel)
                    .await
                    .unwrap()
                    .into_parts();
            assert_eq!(layout.identity, legacy_layout.identity);
            assert_eq!(layout.breakdown, legacy_layout.breakdown);
            drop((legacy_chunks, legacy_media));
            legacy_cleanup.await.unwrap();

            let cancelled = CancellationToken::new();
            cancelled.cancel();
            assert!(matches!(
                SharedSnapshot::new(layout.clone(), arena.clone())
                    .freeze(&resources, &cancelled)
                    .await,
                Err(RunError::Cancelled)
            ));
            let (_, chunks, media, layout, cleanup) = SharedSnapshot::new(layout, arena.clone())
                .freeze(&resources, &cancel)
                .await
                .unwrap()
                .into_parts();
            drop((chunks, media));
            cleanup.await.unwrap();

            let restored =
                canonical_prompt::restore(arena.clone(), resources.clone(), layout, Arc::from([]))
                    .await
                    .unwrap();
            let work = resources.acquire_work().await.unwrap();
            let budget = work.budget();
            let mut recipes = restored.recipes().unwrap().open(0);
            let expected = std::iter::once(Message::System {
                content: (*system_text).clone(),
                provider_options: None,
            })
            .chain(body);
            for (i, message) in expected.enumerate() {
                let recipe = recipes.next().await.unwrap().unwrap();
                assert_eq!(recipe.is_pinned_memory(), i == 1);
                let mut json = Vec::new();
                crate::history::serialize_source::message(
                    &recipe,
                    &budget,
                    &cancel,
                    &mut |bytes| json.write_all(bytes),
                    &mut |_, _| unreachable!(),
                )
                .await
                .unwrap();
                assert_eq!(serde_json::from_slice::<Message>(&json).unwrap(), message);
            }
            assert!(recipes.next().await.unwrap().is_none());
            prompt.close().await.unwrap();
        }
        drop(io);
        effects.seal().unwrap();
        effects.settle().await.unwrap();
        lease.finish();
        root.close().await.unwrap();
    }

    #[tokio::test]
    async fn restored_tool_identifiers_keep_message_order_and_filtering() {
        let (_dir, root, lease, _effects) = open_io().await;
        let resources = ModelPreparationResources::new(PreparationPolicy::default()).unwrap();
        let cancel = CancellationToken::new();
        let io = PreparationIo::new(&lease.store()).unwrap();
        let stage = staging(&resources, 0, &cancel).await.unwrap();
        let arena = CaptureArena::new(io.clone(), None).await.unwrap();
        let mut builder = Builder::new(
            arena.clone(),
            resources.clone(),
            stage.preparation.clone(),
            cancel.clone(),
        )
        .unwrap();

        let call = |id: &str, name: &str, provider_executed| AssistantPart::ToolCall {
            tool_call_id: id.into(),
            tool_name: name.into(),
            input: serde_json::json!({}).into(),
            provider_executed,
            provider_options: None,
        };
        let assistant = Message::Assistant {
            content: vec![
                call("call-z", "lookup_z", None),
                call("call-provider", "lookup_provider", Some(true)),
                AssistantPart::ToolResult {
                    tool_call_id: "call-provider".into(),
                    tool_name: "lookup_provider".into(),
                    output: ToolOutput::Text("provider output".into()),
                    provider_options: None,
                },
                call("call-a", "lookup_a", Some(false)),
            ],
            provider_options: None,
        };
        let Message::Tool { mut content, .. } =
            Message::tool("call-z", "lookup_z", ToolOutput::Text("z".into()))
        else {
            unreachable!();
        };
        for message in [
            Message::notification("call-z", "progress"),
            Message::tool("call-a", "lookup_a", ToolOutput::Text("a".into())),
        ] {
            let Message::Tool { content: parts, .. } = message else {
                unreachable!();
            };
            content.extend(parts);
        }
        let tool = Message::Tool {
            content,
            provider_options: None,
        };
        for message in [&assistant, &tool] {
            builder.append(message.clone(), false).await.unwrap();
        }
        let captured = builder.finish_captured().await.unwrap();
        let restored = canonical_prompt::restore(
            arena.clone(),
            resources.clone(),
            captured.layout.clone(),
            Arc::from([]),
        )
        .await
        .unwrap();
        let context = restored.breakdown();
        assert_eq!(context.assistant.content_bytes, 67);
        assert_eq!(context.assistant.estimated_tokens, 104);
        assert_eq!(context.tool.content_bytes, 30);
        assert_eq!(context.tool.estimated_tokens, 77);
        {
            let work = resources.acquire_work().await.unwrap();
            let budget = work.budget();
            let source = restored.recipes().unwrap();
            let mut metadata = source.open_metadata(0);
            let mut recipes = source.open(0);
            for (message, names, settled) in [
                (
                    assistant,
                    &["lookup_z", "lookup_a"][..],
                    &["call-provider"][..],
                ),
                (tool, &[][..], &["call-z", "call-a"][..]),
            ] {
                let metadata = metadata.next().await.unwrap().unwrap();
                for (list, expected) in [
                    (metadata.local_tool_names, names),
                    (metadata.settled_tool_call_ids, settled),
                ] {
                    let mut ids = list.open(0);
                    for value in expected {
                        let id = ids.next().await.unwrap().unwrap();
                        assert_eq!(
                            read_source_bytes(&text::bytes(id.text, budget.clone()), &budget)
                                .await
                                .unwrap(),
                            value.as_bytes()
                        );
                        assert_eq!(id.identity, <[u8; 32]>::from(Sha256::digest(value)));
                    }
                    assert!(ids.next().await.unwrap().is_none());
                }
                let recipe = recipes.next().await.unwrap().unwrap();
                let mut json = Vec::new();
                crate::history::serialize_source::message(
                    &recipe,
                    &budget,
                    &cancel,
                    &mut |bytes| json.write_all(bytes),
                    &mut |_, _| unreachable!(),
                )
                .await
                .unwrap();
                assert_eq!(serde_json::from_slice::<Message>(&json).unwrap(), message);
            }
        }
        drop((restored, captured, stage));
        arena.close().await.unwrap();
        drop((arena, io));
        lease.finish();
        root.close().await.unwrap();
    }

    #[tokio::test]
    async fn legacy_v2_inline_image_restores_without_media_and_rejects_media_refs() {
        let (_dir, root, lease, _effects) = open_io().await;
        let resources = ModelPreparationResources::new(PreparationPolicy::default()).unwrap();
        let cancel = CancellationToken::new();
        let io = PreparationIo::new(&lease.store()).unwrap();

        let image = b"legacy-v2-inline-image-payload-0123456789".to_vec();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&image);
        let stage = staging(&resources, 0, &cancel).await.unwrap();
        let arena = CaptureArena::new(io.clone(), None).await.unwrap();
        let mut builder = Builder::new(
            arena.clone(),
            resources.clone(),
            stage.preparation.clone(),
            cancel.clone(),
        )
        .unwrap();
        builder
            .append(
                Message::User {
                    content: vec![ContentPart::File {
                        data: FileData::Data(b64),
                        media_type: "image/png".into(),
                        provider_options: None,
                    }],
                    provider_options: None,
                },
                false,
            )
            .await
            .unwrap();
        let captured = builder.finish_captured().await.unwrap();
        assert_eq!(captured.layout.version, 2);

        // Paired checks against the genuine v2 inline-image arena:
        // 1. Non-empty media refs are rejected at directory validation.
        let bogus_digest: [u8; 32] = Sha256::digest(&image).into();
        assert!(
            canonical_prompt::validate_external_media_directory(
                &arena,
                &captured.layout,
                &[(bogus_digest, image.len() as u64)],
                &cancel,
            )
            .await
            .is_err()
        );
        // 2. Empty media validates and restores the exact inline image bytes.
        canonical_prompt::validate_external_media_directory(&arena, &captured.layout, &[], &cancel)
            .await
            .unwrap();
        let restored = canonical_prompt::restore(
            arena.clone(),
            resources.clone(),
            captured.layout.clone(),
            Arc::from([]),
        )
        .await
        .unwrap();
        {
            let work = resources.acquire_work().await.unwrap();
            let Some(MessageRecipe::User { content, .. }) =
                restored.recipes().unwrap().open(0).next().await.unwrap()
            else {
                panic!("expected user message");
            };
            let Some(ContentRecipe::Media { media, .. }) = content.open(0).next().await.unwrap()
            else {
                panic!("expected inline media");
            };
            assert_eq!(
                read_source_bytes(&media.bytes, &work.budget())
                    .await
                    .unwrap(),
                image
            );
        }
        drop((restored, captured, stage));
        arena.close().await.unwrap();
        drop(arena);
        drop(io);
        lease.finish();
        root.close().await.unwrap();
    }

    #[tokio::test]
    async fn external_media_capture_is_single_pass_rewinds_duplicates_and_charges_directory_budget()
    {
        struct CountingBytes {
            data: Arc<[u8]>,
            opens: Arc<AtomicUsize>,
        }
        struct SliceCursor {
            data: Arc<[u8]>,
            pos: usize,
        }
        impl ByteCursor for SliceCursor {
            fn read_chunk(&mut self, mut buffer: ChargedBuffer) -> ReadSource<'_> {
                Box::pin(async move {
                    let rem = self.data.len() - self.pos;
                    let n = rem.min(buffer.as_ref().len());
                    buffer.as_mut()[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
                    self.pos += n;
                    Ok(maka_agent_facts::model::prompt_source::source::SourceRead {
                        buffer,
                        bytes_read: n,
                        eof: self.pos == self.data.len(),
                    })
                })
            }
        }
        impl ByteSource for CountingBytes {
            fn len(&self) -> Option<u64> {
                Some(self.data.len() as u64)
            }
            fn open(&self, _budget: Arc<dyn SourceBudget>) -> Box<dyn ByteCursor> {
                self.opens.fetch_add(1, Ordering::SeqCst);
                Box::new(SliceCursor {
                    data: self.data.clone(),
                    pos: 0,
                })
            }
        }
        struct OneMessage(MessageRecipe);
        impl RecipeSource<MessageRecipe> for OneMessage {
            fn len(&self) -> usize {
                1
            }
            fn open(&self, start: usize) -> Box<dyn RecipeCursor<MessageRecipe>> {
                let item = (start == 0).then(|| self.0.clone());
                struct Once(Option<MessageRecipe>);
                impl RecipeCursor<MessageRecipe> for Once {
                    fn next(&mut self) -> NextRecipe<'_, MessageRecipe> {
                        let item = self.0.take();
                        Box::pin(async move { Ok(item) })
                    }
                }
                Box::new(Once(item))
            }
        }
        impl MessageSource for OneMessage {
            fn open_metadata(&self, _start: usize) -> Box<dyn RecipeCursor<MessageMetadata>> {
                unreachable!("snapshot_prompt only opens recipes")
            }
        }
        struct Parts(Vec<ContentRecipe>);
        impl RecipeSource<ContentRecipe> for Parts {
            fn len(&self) -> usize {
                self.0.len()
            }
            fn open(&self, start: usize) -> Box<dyn RecipeCursor<ContentRecipe>> {
                struct VecCursor(std::vec::IntoIter<ContentRecipe>);
                impl RecipeCursor<ContentRecipe> for VecCursor {
                    fn next(&mut self) -> NextRecipe<'_, ContentRecipe> {
                        let item = self.0.next();
                        Box::pin(async move { Ok(item) })
                    }
                }
                Box::new(VecCursor(Vec::from(&self.0[start..]).into_iter()))
            }
        }

        let (_dir, root, lease, _effects) = open_io().await;
        let resources = ModelPreparationResources::new(PreparationPolicy::default()).unwrap();
        let cancel = CancellationToken::new();
        let io = PreparationIo::new(&lease.store()).unwrap();

        let img_a: Arc<[u8]> = vec![0xAAu8; 4096].into();
        let img_b: Arc<[u8]> = vec![0xBBu8; 4096].into();
        let (opens_a1, opens_b, opens_a2) = (
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
        );
        let make_part = |data: Arc<[u8]>, opens: Arc<AtomicUsize>| ContentRecipe::Media {
            media: MediaSource {
                bytes: SourceBytes::Source(Arc::new(CountingBytes { data, opens })),
                media_type: TextSource::new(
                    SourceBytes::Inline(b"image/png".as_slice().into()),
                    TextEncoding::Utf8,
                ),
                detail: None,
            },
            provider_options: None,
        };
        let prompt = Prompt::from_recipes(
            Arc::new(OneMessage(MessageRecipe::User {
                is_pinned_memory: false,
                content: Arc::new(Parts(vec![
                    make_part(img_a.clone(), opens_a1.clone()),
                    make_part(img_b.clone(), opens_b.clone()),
                    make_part(img_a.clone(), opens_a2.clone()),
                ])),
                provider_options: None,
            })),
            String::from("id"),
            1,
            Default::default(),
        );
        let frozen = snapshot_prompt(io.clone(), resources, &prompt, &cancel)
            .await
            .unwrap();
        assert_eq!(opens_a1.load(Ordering::SeqCst), 1);
        assert_eq!(
            opens_b.load(Ordering::SeqCst),
            1,
            "2nd unique image must be read once"
        );
        assert_eq!(
            opens_a2.load(Ordering::SeqCst),
            1,
            "duplicate image must be read once"
        );
        let (_ref, chunks, media, layout, cleanup) = frozen.into_parts();
        assert_eq!(layout.version, 3);
        assert_eq!(media.len(), 2);
        assert_eq!(
            media[0].reference(),
            ContentBlob::new(img_a.to_vec()).reference()
        );
        assert_eq!(
            media[1].reference(),
            ContentBlob::new(img_b.to_vec()).reference()
        );
        drop((chunks, media));
        cleanup.await.unwrap();

        // Tight staging budget must reject unbounded unique media directory growth.
        let base_meta = 2 * CaptureArena::metadata_bytes()
            + RequestPreparation::metadata_bytes()
            + std::mem::size_of::<ArenaBody>()
            + std::mem::size_of::<ArenaReader<'static>>()
            + 4 * std::mem::size_of::<usize>()
            + Builder::resident_bytes();
        let tight = ModelPreparationResources::new(PreparationPolicy {
            staging_bytes: base_meta + 1024,
            resident_bytes: base_meta + 64 * 1024,
            work_bytes: 64 * 1024,
            progress_bytes: 128 * 1024,
        })
        .unwrap();
        let many_parts: Vec<_> = (0u8..20)
            .map(|i| ContentRecipe::Media {
                media: MediaSource {
                    bytes: SourceBytes::Inline(vec![i; 64].into()),
                    media_type: TextSource::new(
                        SourceBytes::Inline(b"image/png".as_slice().into()),
                        TextEncoding::Utf8,
                    ),
                    detail: None,
                },
                provider_options: None,
            })
            .collect();
        let big_prompt = Prompt::from_recipes(
            Arc::new(OneMessage(MessageRecipe::User {
                is_pinned_memory: false,
                content: Arc::new(Parts(many_parts)),
                provider_options: None,
            })),
            String::from("many"),
            1,
            Default::default(),
        );
        let err = snapshot_prompt(io.clone(), tight, &big_prompt, &cancel).await;
        assert!(
            err.is_err(),
            "unique media directory growth must hit staging plan_directory budget"
        );
        drop(io);
        lease.finish();
        root.close().await.unwrap();
    }

    #[tokio::test]
    async fn prompt_prefix_snapshot_matches_full_replay_bit_for_bit() {
        use crate::preparation::PromptBuilder;
        use maka_model::prompt::{AssistantPart, Message, ToolOutput};

        let (_dir, root, lease, _effects) = open_io().await;
        let resources = ModelPreparationResources::new(PreparationPolicy::default()).unwrap();
        let cancel = CancellationToken::new();
        let io = PreparationIo::new(&lease.store()).unwrap();

        let system = Arc::new("System instructions for bit-exact prefix test.".to_owned());
        let system_recipe = crate::prepared_prompt::OwnedOverlay::system(system.clone()).recipe();

        let round_messages: Vec<Message> = vec![
            Message::user("Initial user request"),
            Message::Assistant {
                content: vec![
                    AssistantPart::Text {
                        text: "Calling read tool".into(),
                        provider_options: None,
                    },
                    AssistantPart::ToolCall {
                        tool_call_id: "call-1".into(),
                        tool_name: "read".into(),
                        input: serde_json::json!({"path": "a.txt"}).into(),
                        provider_options: None,
                        provider_executed: None,
                    },
                ],
                provider_options: None,
            },
            Message::tool("call-1", "read", ToolOutput::Text("A".repeat(70_000))),
            Message::Assistant {
                content: vec![AssistantPart::ToolCall {
                    tool_call_id: "call-2".into(),
                    tool_name: "write".into(),
                    input: serde_json::json!({"path": "b.txt", "content": "B".repeat(20_000)})
                        .into(),
                    provider_options: None,
                    provider_executed: None,
                }],
                provider_options: None,
            },
            Message::tool("call-2", "write", ToolOutput::Text("ok".repeat(16_384))),
        ];

        // Build incrementally across two prefix snapshots.
        let mut step1 = PromptBuilder::new(io.clone(), resources.clone(), &cancel)
            .await
            .unwrap();
        for msg in &round_messages[..3] {
            step1.append(msg.clone()).await.unwrap();
        }
        let prefix1 = step1
            .snapshot_prefix()
            .await
            .unwrap()
            .expect("resident prefix");
        let (p1, snap1) = step1
            .finish_with_system(Some(&system_recipe))
            .await
            .unwrap();
        let snap1 = snap1.expect("shared snapshot");
        let frozen1 = snap1.freeze(&resources, &cancel).await.unwrap();
        let (ref1, chunks1, _, _layout1, cleanup1) = frozen1.into_parts();
        let chunk_refs1: Vec<_> = chunks1.iter().map(|c| c.reference().clone()).collect();
        drop(chunks1);
        p1.close().await.unwrap();
        cleanup1.await.unwrap();

        let mut step2 =
            PromptBuilder::from_prefix(io.clone(), resources.clone(), &cancel, &prefix1)
                .await
                .unwrap();
        for msg in &round_messages[3..] {
            step2.append(msg.clone()).await.unwrap();
        }
        let prefix2 = step2
            .snapshot_prefix()
            .await
            .unwrap()
            .expect("resident prefix");
        let (p2, snap2) = step2
            .finish_with_system(Some(&system_recipe))
            .await
            .unwrap();
        let snap2 = snap2.expect("shared snapshot");
        let frozen2 = snap2.freeze(&resources, &cancel).await.unwrap();
        let (ref2, chunks2, _, layout2, cleanup2) = frozen2.into_parts();
        let chunk_refs2: Vec<_> = chunks2.iter().map(|c| c.reference().clone()).collect();
        drop(chunks2);
        p2.close().await.unwrap();
        cleanup2.await.unwrap();

        // Build full sequence from scratch and assert exact identity, digest, and chunk equality.
        let mut full = PromptBuilder::new(io.clone(), resources.clone(), &cancel)
            .await
            .unwrap();
        for msg in &round_messages {
            full.append(msg.clone()).await.unwrap();
        }
        let (pf, snapf) = full.finish_with_system(Some(&system_recipe)).await.unwrap();
        let snapf = snapf.expect("shared snapshot");
        let frozenf = snapf.freeze(&resources, &cancel).await.unwrap();
        let (reff, chunksf, _, layoutf, cleanupf) = frozenf.into_parts();
        let chunk_refsf: Vec<_> = chunksf.iter().map(|c| c.reference().clone()).collect();
        drop(chunksf);
        pf.close().await.unwrap();
        cleanupf.await.unwrap();

        assert_eq!(layout2.identity, layoutf.identity);
        assert_eq!(layout2.message_count, layoutf.message_count);
        assert_eq!(layout2.index_offset, layoutf.index_offset);
        assert_eq!(layout2.breakdown, layoutf.breakdown);
        assert_eq!(ref2, reff);
        assert_eq!(chunk_refs2, chunk_refsf);
        // Full middle 32 KiB chunks after message 0 (chunk 1) must be bit-for-bit identical between steps.
        assert!(chunk_refs1.len() >= 3 && chunk_refs2.len() > chunk_refs1.len());
        assert_eq!(chunk_refs1[1], chunk_refs2[1]);
        assert_ne!(ref1, ref2);
        drop((p1, p2, pf, prefix1, prefix2, io));
        lease.finish();
        root.close().await.unwrap();
    }
}
