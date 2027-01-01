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

//! Host-owned Markdown Notes storage and managed media assets.
//!
//! Stores personal notes as real UTF-8 `.md` files under `<state_root>/notes/`
//! and content-addressed media assets under `<state_root>/notes/assets/`,
//! keeping them accessible to UI clients across devices and to Agents via
//! Service-to-Tool projection.

use base64::Engine as _;
use cap_fs_ext::DirExt as _;
use cap_std::fs::Dir;
use futures_util::future::BoxFuture;
use maka_host_runtime::application::{
    Context, Handler, HandlerError, HandlerResult, HandlerValue, NativeActivation, NativeContext,
    NativeOwner, NativeRegistry,
};
mod ax;
mod links;

use maka_notes_api::{
    AbortAssetUploadInput, AbortAssetUploadOutput, AppendAssetChunkInput, AppendAssetChunkOutput,
    ApplyPatchInput, ApplyPatchOutput, BacklinksInput, BacklinksOutput, BeginAssetUploadInput,
    BeginAssetUploadOutput, Configuration, CreateFolderInput, CreateFolderOutput, CreateInput,
    CreateOutput, DeleteAssetsInput, DeleteAssetsOutput, DeleteFolderInput, DeleteFolderOutput,
    DeleteInput, DeleteOutput, EXPORT, EditInput, EditOutput, FinishAssetUploadInput,
    IMPLEMENTATION, ImportAssetInput, ListAssetsInput, ListAssetsOutput, ListInput, ListOutput,
    MoveFolderInput, MoveFolderOutput, MoveInput, MoveOutput, MovedNoteRef, NoteAsset,
    NoteAssetInfo, NoteAssetRef, NoteDocument, NoteSummary, PatchInput, ReadAssetChunkInput,
    ReadAssetChunkOutput, ReadAssetInput, ReadAssetOutput, ReadInput, ReadOutput,
    ResolveAssetInput, ResolveAssetOutput, ResolveLinkInput, ResolveLinkOutput, ResolvedAsset,
    SearchInput, SearchOutput, StoreAssetInput, StoreAssetOutput, WatchEvent, WatchInput,
    WriteAction, WriteInput, WriteOutput, contract,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read as _, Seek as _, SeekFrom, Write as _},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{Mutex, broadcast};
use tokio_util::sync::CancellationToken;

/// Bounded per-chunk ceiling so each RPC call stays well under the 16 MiB
/// control frame limit and 64 MiB out-of-band resource window, while total
/// streamed asset size is unbounded.
const MAX_UPLOAD_CHUNK_BYTES: usize = 4 * 1024 * 1024;
const DEFAULT_READ_CHUNK_BYTES: usize = 2 * 1024 * 1024;
const MAX_READ_CHUNK_BYTES: usize = 4 * 1024 * 1024;
/// Guard on single-shot readAsset so base64 JSON stays below the 16 MiB RPC
/// frame limit; larger assets stream through readAssetChunk.
const MAX_INLINE_READ_ASSET_BYTES: u64 = 10 * 1024 * 1024;
const MAX_ACTIVE_UPLOADS: usize = 64;
const STALE_TEMP_TTL: Duration = Duration::from_secs(60 * 60);
const MAX_NOTE_BYTES: usize = 8 * 1024 * 1024;

pub fn provide(registry: &mut NativeRegistry) -> Result<(), String> {
    registry.insert(
        IMPLEMENTATION.into(),
        Arc::new(|context, input| Box::pin(activate(context, input))),
    )
}

async fn activate(context: NativeContext, input: Value) -> NativeActivation {
    let opened = async {
        let _config: Configuration =
            serde_json::from_value(input).map_err(|_| "notes_configuration_invalid".to_owned())?;
        let persistence = context
            .persistence()
            .ok_or_else(|| "notes_requires_persistence".to_owned())?;
        let root = persistence
            .store()
            .owned_root()
            .map_err(|_| "notes_root_unavailable".to_owned())?;
        let identity = serde_json::to_vec(&(
            context.package().id.as_str(),
            maka_plugin_core::scope::Scope::Profile,
        ))
        .map_err(|_| "notes_namespace_serialize_failed".to_owned())?;
        let dir_hash = hex::encode(Sha256::digest(identity));
        let legacy_dir = root.canonical_path().join("notes");
        let notes_dir = root.canonical_path().join("plugin-data").join(dir_hash);
        let dir_for_init = notes_dir.clone();
        tokio::task::spawn_blocking(move || {
            migrate_legacy_dir_once(&legacy_dir, &dir_for_init)?;
            ensure_dirs(&dir_for_init)?;
            sweep_stale_temp_assets(&dir_for_init);
            Ok::<_, String>(())
        })
        .await
        .map_err(|_| "notes_init_join_failed".to_owned())??;
        let (events, _) = broadcast::channel(128);
        Ok::<_, String>(Arc::new(NotesStore {
            root_id: root.root_id().to_owned(),
            notes_dir,
            write_lock: Mutex::new(()),
            summary_cache: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
            link_index_cache: links::new_link_index_cache(),
            active_uploads: std::sync::Mutex::new(BTreeMap::new()),
            events,
            stopping: CancellationToken::new(),
        }))
    }
    .await;

    match opened {
        Ok(store) => {
            let service = Arc::new(Service(store));
            NativeActivation {
                exports: Ok(BTreeMap::from([(
                    EXPORT.into(),
                    maka_plugin_core::runtime::Published {
                        contract: contract(),
                        value: service.clone() as Arc<dyn Handler>,
                    },
                )])),
                owner: service,
            }
        }
        Err(error) => NativeActivation {
            exports: Err(error),
            owner: Arc::new(()),
        },
    }
}

struct CachedSummary {
    modified: Option<SystemTime>,
    len: u64,
    summary: NoteSummary,
    search_haystack: String,
    asset_refs: Vec<String>,
}

type SummaryMap = BTreeMap<String, Arc<CachedSummary>>;
type SummaryCache = Arc<std::sync::Mutex<SummaryMap>>;

const UPLOAD_IDLE_TTL: Duration = Duration::from_secs(30 * 60);

struct ActiveUpload {
    tmp_path: PathBuf,
    file: Option<fs::File>,
    mime: String,
    ext: String,
    hasher: Sha256,
    bytes_written: u64,
    last_activity: Instant,
    committed: bool,
}

fn drop_uploads_off_thread(uploads: Vec<Arc<Mutex<ActiveUpload>>>) {
    if uploads.is_empty() {
        return;
    }
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn_blocking(move || drop(uploads));
    } else {
        drop(uploads);
    }
}

impl Drop for ActiveUpload {
    fn drop(&mut self) {
        let file = self.file.take();
        let unlink_path = (!self.committed).then(|| std::mem::take(&mut self.tmp_path));
        if file.is_none() && unlink_path.is_none() {
            return;
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn_blocking(move || {
                drop(file);
                if let Some(path) = unlink_path
                    && !path.as_os_str().is_empty()
                {
                    let _ = fs::remove_file(path);
                }
            });
        } else {
            drop(file);
            if let Some(path) = unlink_path
                && !path.as_os_str().is_empty()
            {
                let _ = fs::remove_file(path);
            }
        }
    }
}

struct NotesStore {
    root_id: String,
    notes_dir: PathBuf,
    write_lock: Mutex<()>,
    summary_cache: SummaryCache,
    link_index_cache: links::LinkIndexCache,
    active_uploads: std::sync::Mutex<BTreeMap<String, Arc<Mutex<ActiveUpload>>>>,
    events: broadcast::Sender<WatchEvent>,
    stopping: CancellationToken,
}

struct Service(Arc<NotesStore>);

impl NativeOwner for Service {
    fn execution_basis(&self) -> Option<Value> {
        serde_json::to_value(&self.0.root_id).ok()
    }

    fn prepare_retirement(
        &self,
    ) -> Option<Box<dyn maka_host_runtime::application::NativeRetirement>> {
        let now = Instant::now();
        let has_live_upload = self.0.active_uploads.lock().ok()?.values().any(|entry| {
            entry.try_lock().map_or(true, |guard| {
                now.duration_since(guard.last_activity) < UPLOAD_IDLE_TTL
            })
        });
        (!has_live_upload).then(|| Box::new(()) as _)
    }

    fn close(&self) -> BoxFuture<'static, Result<(), String>> {
        self.0.stopping.cancel();
        let drained: Vec<Arc<Mutex<ActiveUpload>>> = self
            .0
            .active_uploads
            .lock()
            .map(|mut guard| std::mem::take(&mut *guard).into_values().collect())
            .unwrap_or_default();
        drop_uploads_off_thread(drained);
        Box::pin(async { Ok(()) })
    }
}

impl Handler for Service {
    fn call(
        &self,
        method: String,
        input: Value,
        context: Context,
    ) -> BoxFuture<'static, HandlerResult> {
        let store = self.0.clone();
        Box::pin(async move {
            if store.stopping.is_cancelled() || context.scope().cancellation.is_cancelled() {
                return Err(HandlerError::from("notes_closed"));
            }
            match method.as_str() {
                "list" => {
                    let input: ListInput = serde_json::from_value(input)
                        .map_err(|e| HandlerError::from(format!("notes_list_invalid: {e}")))?;
                    let output = store.list(input).await.map_err(HandlerError::from)?;
                    encode(output)
                }
                "search" => {
                    let input: SearchInput = serde_json::from_value(input)
                        .map_err(|e| HandlerError::from(format!("notes_search_invalid: {e}")))?;
                    let output = store.search(input).await.map_err(HandlerError::from)?;
                    encode(output)
                }
                "read" => {
                    let input: ReadInput = serde_json::from_value(input)
                        .map_err(|e| HandlerError::from(format!("notes_read_invalid: {e}")))?;
                    let output = store.read(input).await.map_err(HandlerError::from)?;
                    encode(output)
                }
                "resolveLink" => {
                    let input: ResolveLinkInput = serde_json::from_value(input).map_err(|e| {
                        HandlerError::from(format!("notes_resolve_link_invalid: {e}"))
                    })?;
                    let output = store
                        .resolve_link(input)
                        .await
                        .map_err(HandlerError::from)?;
                    encode(output)
                }
                "backlinks" => {
                    let input: BacklinksInput = serde_json::from_value(input)
                        .map_err(|e| HandlerError::from(format!("notes_backlinks_invalid: {e}")))?;
                    let output = store.backlinks(input).await.map_err(HandlerError::from)?;
                    encode(output)
                }
                "applyPatch" => {
                    let input: ApplyPatchInput = serde_json::from_value(input).map_err(|e| {
                        HandlerError::from(format!("notes_apply_patch_invalid: {e}"))
                    })?;
                    let output = store.apply_patch(input).await.map_err(HandlerError::from)?;
                    encode(output)
                }
                "readAsset" => {
                    let input: ReadAssetInput = serde_json::from_value(input).map_err(|e| {
                        HandlerError::from(format!("notes_read_asset_invalid: {e}"))
                    })?;
                    let output = store
                        .read_asset(&input.id)
                        .await
                        .map_err(HandlerError::from)?;
                    encode(output)
                }
                "readAssetChunk" => {
                    let input: ReadAssetChunkInput =
                        serde_json::from_value(input).map_err(|e| {
                            HandlerError::from(format!("notes_read_asset_chunk_invalid: {e}"))
                        })?;
                    let output = store
                        .read_asset_chunk(input)
                        .await
                        .map_err(HandlerError::from)?;
                    encode(output)
                }
                "create" => {
                    let input: CreateInput = serde_json::from_value(input)
                        .map_err(|e| HandlerError::from(format!("notes_create_invalid: {e}")))?;
                    let output = store.create(input).await.map_err(HandlerError::from)?;
                    encode(output)
                }
                "edit" => {
                    let input: EditInput = serde_json::from_value(input)
                        .map_err(|e| HandlerError::from(format!("notes_edit_invalid: {e}")))?;
                    let output = store.edit(input).await.map_err(HandlerError::from)?;
                    encode(output)
                }
                "patch" => {
                    let input: PatchInput = serde_json::from_value(input)
                        .map_err(|e| HandlerError::from(format!("notes_patch_invalid: {e}")))?;
                    let output = store.patch(input).await.map_err(HandlerError::from)?;
                    encode(output)
                }
                "moveNote" => {
                    let input: MoveInput = serde_json::from_value(input)
                        .map_err(|e| HandlerError::from(format!("notes_move_invalid: {e}")))?;
                    let output = store.move_note(input).await.map_err(HandlerError::from)?;
                    encode(output)
                }
                "write" => {
                    let input: WriteInput = serde_json::from_value(input)
                        .map_err(|e| HandlerError::from(format!("notes_write_invalid: {e}")))?;
                    let output = store.write(input).await.map_err(HandlerError::from)?;
                    encode(output)
                }
                "createFolder" => {
                    let input: CreateFolderInput = serde_json::from_value(input).map_err(|e| {
                        HandlerError::from(format!("notes_create_folder_invalid: {e}"))
                    })?;
                    let output = store
                        .create_folder(input)
                        .await
                        .map_err(HandlerError::from)?;
                    encode(output)
                }
                "deleteFolder" => {
                    let input: DeleteFolderInput = serde_json::from_value(input).map_err(|e| {
                        HandlerError::from(format!("notes_delete_folder_invalid: {e}"))
                    })?;
                    let output = store
                        .delete_folder(input)
                        .await
                        .map_err(HandlerError::from)?;
                    encode(output)
                }
                "moveFolder" => {
                    let input: MoveFolderInput = serde_json::from_value(input).map_err(|e| {
                        HandlerError::from(format!("notes_move_folder_invalid: {e}"))
                    })?;
                    let output = store.move_folder(input).await.map_err(HandlerError::from)?;
                    encode(output)
                }
                "delete" => {
                    let input: DeleteInput = serde_json::from_value(input)
                        .map_err(|e| HandlerError::from(format!("notes_delete_invalid: {e}")))?;
                    let output = store.delete(&input.id).await.map_err(HandlerError::from)?;
                    encode(output)
                }
                "storeAsset" => {
                    let input: StoreAssetInput = serde_json::from_value(input).map_err(|e| {
                        HandlerError::from(format!("notes_store_asset_invalid: {e}"))
                    })?;
                    let output = store.store_asset(input).await.map_err(HandlerError::from)?;
                    encode(output)
                }
                "importAsset" => {
                    let input: ImportAssetInput = serde_json::from_value(input).map_err(|e| {
                        HandlerError::from(format!("notes_import_asset_invalid: {e}"))
                    })?;
                    let output = store
                        .import_asset(input)
                        .await
                        .map_err(HandlerError::from)?;
                    encode(output)
                }
                "beginAssetUpload" => {
                    let input: BeginAssetUploadInput =
                        serde_json::from_value(input).map_err(|e| {
                            HandlerError::from(format!("notes_begin_upload_invalid: {e}"))
                        })?;
                    let output = store
                        .begin_asset_upload(input)
                        .await
                        .map_err(HandlerError::from)?;
                    encode(output)
                }
                "appendAssetChunk" => {
                    let input: AppendAssetChunkInput =
                        serde_json::from_value(input).map_err(|e| {
                            HandlerError::from(format!("notes_append_chunk_invalid: {e}"))
                        })?;
                    let resource_bytes = match context.attachments().get("chunk") {
                        Some(resource) => {
                            let len = resource.bytes();
                            if len == 0 {
                                return Err(HandlerError::from("notes_asset_chunk_empty"));
                            }
                            if len > MAX_UPLOAD_CHUNK_BYTES {
                                return Err(HandlerError::from("notes_asset_chunk_too_large"));
                            }
                            Some(resource.read(0..len).map_err(|e| {
                                HandlerError::from(format!("notes_asset_chunk_read_failed: {e}"))
                            })?)
                        }
                        None => None,
                    };
                    let output = store
                        .append_asset_chunk(input, resource_bytes)
                        .await
                        .map_err(HandlerError::from)?;
                    encode(output)
                }
                "finishAssetUpload" => {
                    let input: FinishAssetUploadInput =
                        serde_json::from_value(input).map_err(|e| {
                            HandlerError::from(format!("notes_finish_upload_invalid: {e}"))
                        })?;
                    let output = store
                        .finish_asset_upload(&input.upload_id)
                        .await
                        .map_err(HandlerError::from)?;
                    encode(output)
                }
                "abortAssetUpload" => {
                    let input: AbortAssetUploadInput =
                        serde_json::from_value(input).map_err(|e| {
                            HandlerError::from(format!("notes_abort_upload_invalid: {e}"))
                        })?;
                    let output = store
                        .abort_asset_upload(&input.upload_id)
                        .await
                        .map_err(HandlerError::from)?;
                    encode(output)
                }
                "resolveAsset" => {
                    let input: ResolveAssetInput = serde_json::from_value(input).map_err(|e| {
                        HandlerError::from(format!("notes_resolve_asset_invalid: {e}"))
                    })?;
                    let output = store
                        .resolve_asset(&input.id)
                        .await
                        .map_err(HandlerError::from)?;
                    encode(output)
                }
                "listAssets" => {
                    let _input: ListAssetsInput = serde_json::from_value(input).map_err(|e| {
                        HandlerError::from(format!("notes_list_assets_invalid: {e}"))
                    })?;
                    let output = store.list_assets().await.map_err(HandlerError::from)?;
                    encode(output)
                }
                "deleteAssets" => {
                    let input: DeleteAssetsInput = serde_json::from_value(input).map_err(|e| {
                        HandlerError::from(format!("notes_delete_assets_invalid: {e}"))
                    })?;
                    let output = store
                        .delete_assets(input)
                        .await
                        .map_err(HandlerError::from)?;
                    encode(output)
                }
                "watch" => {
                    let _input: WatchInput = serde_json::from_value(input)
                        .map_err(|e| HandlerError::from(format!("notes_watch_invalid: {e}")))?;
                    store.watch(&context).await.map_err(HandlerError::from)?;
                    Ok(HandlerValue::Json(Value::Null))
                }
                _ => Err(HandlerError::from(format!(
                    "notes_unknown_method: {method}"
                ))),
            }
        })
    }
}

fn encode<T: serde::Serialize>(value: T) -> HandlerResult {
    serde_json::to_value(value)
        .map(HandlerValue::Json)
        .map_err(|e| HandlerError::from(format!("notes_encode_failed: {e}")))
}

fn build_cached_summary(
    id: &str,
    content: &str,
    modified: Option<SystemTime>,
    len: u64,
    updated_at: u64,
) -> Arc<CachedSummary> {
    let parsed = parse_frontmatter(content);
    let title = extract_title(content, "Untitled");
    let search_haystack = format!(
        "{}\n{}\n{}\n{}",
        id.to_lowercase(),
        title.to_lowercase(),
        parsed.tags.join(" ").to_lowercase(),
        content.to_lowercase()
    );
    let asset_refs = extract_asset_refs(content);
    let link_refs = links::extract_note_links(content);
    let deduped_links = links::dedup_link_targets(&link_refs);
    Arc::new(CachedSummary {
        modified,
        len,
        summary: NoteSummary {
            id: id.to_owned(),
            title,
            uri: note_uri(id),
            status: parsed.status,
            tags: parsed.tags,
            priority: parsed.priority,
            links: deduped_links,
            link_refs,
            revision: revision_of(content),
            updated_at,
        },
        search_haystack,
        asset_refs,
    })
}

struct WrittenNote {
    note: NoteDocument,
    modified: Option<SystemTime>,
    len: u64,
}

fn upsert_cached_summary_sync(
    summary_cache: &std::sync::Mutex<SummaryMap>,
    link_index_cache: &links::LinkIndexCache,
    written: &WrittenNote,
) {
    let cached = build_cached_summary(
        &written.note.id,
        &written.note.content,
        written.modified,
        written.len,
        written.note.updated_at,
    );
    if let Ok(mut guard) = summary_cache.lock() {
        guard.insert(written.note.id.clone(), Arc::clone(&cached));
    }
    link_index_cache.upsert_note(cached);
}

fn remove_cached_note_sync(
    summary_cache: &std::sync::Mutex<SummaryMap>,
    link_index_cache: &links::LinkIndexCache,
    id: &str,
) {
    if let Ok(mut guard) = summary_cache.lock() {
        guard.remove(id);
    }
    link_index_cache.remove_note(id);
}

impl NotesStore {
    fn invalidate_summary(&self, id: &str) {
        if let Ok(mut guard) = self.summary_cache.lock() {
            guard.remove(id);
        }
        self.link_index_cache.mark_dirty();
    }

    async fn list(&self, input: ListInput) -> Result<ListOutput, String> {
        let dir = self.notes_dir.clone();
        let cache = self.summary_cache.clone();
        let link_index_cache = self.link_index_cache.clone();
        let query = input.query.map(|q| q.trim().to_lowercase());
        let mut out = tokio::task::spawn_blocking(move || {
            let start_version = link_index_cache.snapshot_version();
            let (summaries, folders) = scan_summaries_snapshot(&dir, &cache)?;
            if link_index_cache.sync_from_scan(&summaries, start_version)
                && let Ok(mut guard) = cache.lock()
            {
                *guard = summaries.clone();
            }
            Ok::<_, String>(build_list_output(&summaries, folders, query.as_deref()))
        })
        .await
        .map_err(|_| "notes_list_join_failed".to_owned())??;
        out.root_id = Some(self.root_id.clone());
        Ok(out)
    }

    async fn search(&self, input: SearchInput) -> Result<SearchOutput, String> {
        let dir = self.notes_dir.clone();
        let cache = self.summary_cache.clone();
        tokio::task::spawn_blocking(move || ax::search_notes_sync(&dir, &cache, &input))
            .await
            .map_err(|_| "notes_search_join_failed".to_owned())?
    }

    async fn read(&self, input: ReadInput) -> Result<ReadOutput, String> {
        let dir = self.notes_dir.clone();
        tokio::task::spawn_blocking(move || ax::read_note_sync(&dir, &input))
            .await
            .map_err(|_| "notes_read_join_failed".to_owned())?
    }

    async fn resolve_link(&self, input: ResolveLinkInput) -> Result<ResolveLinkOutput, String> {
        let dir = self.notes_dir.clone();
        let summary_cache = self.summary_cache.clone();
        let link_index_cache = self.link_index_cache.clone();
        tokio::task::spawn_blocking(move || {
            links::resolve_link_sync(&dir, &summary_cache, &link_index_cache, &input)
        })
        .await
        .map_err(|_| "notes_resolve_link_join_failed".to_owned())?
    }

    async fn backlinks(&self, input: BacklinksInput) -> Result<BacklinksOutput, String> {
        let dir = self.notes_dir.clone();
        let summary_cache = self.summary_cache.clone();
        let link_index_cache = self.link_index_cache.clone();
        tokio::task::spawn_blocking(move || {
            links::backlinks_sync(&dir, &summary_cache, &link_index_cache, &input)
        })
        .await
        .map_err(|_| "notes_backlinks_join_failed".to_owned())?
    }

    async fn apply_patch(&self, input: ApplyPatchInput) -> Result<ApplyPatchOutput, String> {
        let _guard = self.write_lock.lock().await;
        let dir = self.notes_dir.clone();
        let result = tokio::task::spawn_blocking(move || ax::apply_patch_sync(&dir, &input))
            .await
            .map_err(|_| "notes_apply_patch_join_failed".to_owned())?;
        let outcome = match result {
            Ok(outcome) => outcome,
            Err(err) => {
                if let Ok(mut guard) = self.summary_cache.lock() {
                    guard.clear();
                }
                self.link_index_cache.mark_dirty();
                return Err(err);
            }
        };
        for id in outcome.invalidated_ids {
            self.invalidate_summary(&id);
        }
        for event in outcome.events {
            let _ = self.events.send(event);
        }
        Ok(outcome.output)
    }

    async fn create(&self, input: CreateInput) -> Result<CreateOutput, String> {
        let id = match input.id {
            Some(ref raw) if !raw.trim().is_empty() => {
                validate_id(raw.trim())?;
                raw.trim().to_owned()
            }
            _ => format!("n-{}", uuid::Uuid::now_v7().simple()),
        };
        let title = input
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Untitled")
            .to_owned();
        let content = input.content.unwrap_or_else(|| format!("# {title}\n\n"));
        if content.len() > MAX_NOTE_BYTES {
            return Err("notes_content_too_large".into());
        }
        let _guard = self.write_lock.lock().await;
        let dir = self.notes_dir.clone();
        let summary_cache = self.summary_cache.clone();
        let link_index_cache = self.link_index_cache.clone();
        let id_clone = id.clone();
        let note = tokio::task::spawn_blocking(move || {
            ensure_dirs(&dir)?;
            if note_path(&dir, &id_clone).exists() {
                return Err(format!(
                    "notes_already_exists: note `{id_clone}` already exists; use NotePatch with expectedRevisions"
                ));
            }
            let written = write_note_with_meta_sync(&dir, &id_clone, &content)?;
            upsert_cached_summary_sync(&summary_cache, &link_index_cache, &written);
            Ok::<_, String>(written.note)
        })
        .await
        .map_err(|_| "notes_create_join_failed".to_owned())??;
        let _ = self.events.send(WatchEvent::Changed {
            id: note.id.clone(),
            revision: note.revision.clone(),
        });
        Ok(CreateOutput { note })
    }

    async fn edit(&self, input: EditInput) -> Result<EditOutput, String> {
        validate_id(&input.id)?;
        if input.content.len() > MAX_NOTE_BYTES {
            return Err("notes_content_too_large".into());
        }
        let _guard = self.write_lock.lock().await;
        let dir = self.notes_dir.clone();
        let summary_cache = self.summary_cache.clone();
        let link_index_cache = self.link_index_cache.clone();
        let id = input.id.clone();
        let expected = input.expected_revision.clone();
        let content = input.content;
        let outcome = tokio::task::spawn_blocking(move || {
            let existing = read_sync(&dir, &id)?.note;
            let Some(current) = existing else {
                return Ok::<_, String>(EditOutput::NotFound);
            };
            if let Some(exp) = expected
                && exp != current.revision
            {
                return Ok(EditOutput::Conflict { current });
            }
            let written = write_note_with_meta_sync(&dir, &id, &content)?;
            upsert_cached_summary_sync(&summary_cache, &link_index_cache, &written);
            Ok(EditOutput::Updated { note: written.note })
        })
        .await
        .map_err(|_| "notes_edit_join_failed".to_owned())??;
        if let EditOutput::Updated { ref note } = outcome {
            let _ = self.events.send(WatchEvent::Changed {
                id: note.id.clone(),
                revision: note.revision.clone(),
            });
        }
        Ok(outcome)
    }

    async fn patch(&self, input: PatchInput) -> Result<EditOutput, String> {
        validate_id(&input.id)?;
        if input.old_string.is_empty() {
            return Err("notes_patch_empty_old_string".into());
        }
        let _guard = self.write_lock.lock().await;
        let dir = self.notes_dir.clone();
        let summary_cache = self.summary_cache.clone();
        let link_index_cache = self.link_index_cache.clone();
        let id = input.id.clone();
        let expected = input.expected_revision.clone();
        let old_str = input.old_string;
        let new_str = input.new_string;
        let replace_all = input.replace_all;
        let outcome = tokio::task::spawn_blocking(move || {
            let existing = read_sync(&dir, &id)?.note;
            let Some(current) = existing else {
                return Ok::<_, String>(EditOutput::NotFound);
            };
            if let Some(exp) = expected
                && exp != current.revision
            {
                return Ok(EditOutput::Conflict { current });
            }
            let Some(first_pos) = current.content.find(&old_str) else {
                return Err("notes_patch_not_found: oldString not found in note".into());
            };
            let next_start = first_pos
                + current.content[first_pos..]
                    .chars()
                    .next()
                    .map_or(1, char::len_utf8);
            if !replace_all && current.content[next_start..].contains(&old_str) {
                return Err(
                    "notes_patch_ambiguous: oldString matched multiple times; provide more surrounding context or set replaceAll=true"
                        .into(),
                );
            }
            let replace_count = if replace_all {
                current.content.matches(&old_str).count()
            } else {
                1
            };
            let removed = replace_count
                .checked_mul(old_str.len())
                .ok_or_else(|| "notes_content_too_large".to_owned())?;
            let added = replace_count
                .checked_mul(new_str.len())
                .ok_or_else(|| "notes_content_too_large".to_owned())?;
            let next_len = current
                .content
                .len()
                .checked_sub(removed)
                .and_then(|base| base.checked_add(added))
                .ok_or_else(|| "notes_content_too_large".to_owned())?;
            if next_len > MAX_NOTE_BYTES {
                return Err("notes_content_too_large".into());
            }
            let next_content = if replace_all {
                current.content.replace(&old_str, &new_str)
            } else {
                current.content.replacen(&old_str, &new_str, 1)
            };
            let written = write_note_with_meta_sync(&dir, &id, &next_content)?;
            upsert_cached_summary_sync(&summary_cache, &link_index_cache, &written);
            Ok(EditOutput::Updated { note: written.note })
        })
        .await
        .map_err(|_| "notes_patch_join_failed".to_owned())??;
        if let EditOutput::Updated { ref note } = outcome {
            let _ = self.events.send(WatchEvent::Changed {
                id: note.id.clone(),
                revision: note.revision.clone(),
            });
        }
        Ok(outcome)
    }

    async fn move_note(&self, input: MoveInput) -> Result<MoveOutput, String> {
        let src_id = input.id.trim().to_owned();
        let dst_id = input.target_id.trim().to_owned();
        validate_id(&src_id)?;
        validate_id(&dst_id)?;
        let _guard = self.write_lock.lock().await;
        let dir = self.notes_dir.clone();
        let summary_cache = self.summary_cache.clone();
        let link_index_cache = self.link_index_cache.clone();
        let src_clone = src_id.clone();
        let dst_clone = dst_id.clone();
        let retitling = input.title.is_some();
        let note = tokio::task::spawn_blocking(move || {
            let mut note = read_sync(&dir, &src_clone)?
                .note
                .ok_or_else(|| format!("notes_not_found: {src_clone}"))?;
            let src_path = note_path(&dir, &src_clone);
            let dst_path = note_path(&dir, &dst_clone);
            let updated = input
                .title
                .as_deref()
                .map(|title| retitle(&note.content, title))
                .transpose()?;
            if src_clone != dst_clone {
                if dst_path
                    .try_exists()
                    .map_err(|e| format!("notes_stat_failed: {e}"))?
                    && !is_case_only_leaf_rename(&src_path, &dst_path)
                {
                    return Err(format!(
                        "notes_already_exists: target note {dst_clone} already exists"
                    ));
                }
                if let Some(parent) = dst_path.parent() {
                    fs::create_dir_all(parent).map_err(|e| format!("notes_mkdir_failed: {e}"))?;
                }
                fs::rename(&src_path, &dst_path).map_err(|e| format!("notes_move_failed: {e}"))?;
            }
            if let Some(content) = updated {
                let written =
                    write_note_with_meta_sync(&dir, &dst_clone, &content).or_else(|error| {
                        if src_clone != dst_clone {
                            fs::rename(&dst_path, &src_path)
                                .map_err(|e| format!("{error}; notes_move_rollback_failed: {e}"))?;
                        }
                        Err(error)
                    })?;
                if src_clone != dst_clone {
                    remove_cached_note_sync(&summary_cache, &link_index_cache, &src_clone);
                }
                upsert_cached_summary_sync(&summary_cache, &link_index_cache, &written);
                return Ok(written.note);
            }
            note.uri = note_uri(&dst_clone);
            note.id = dst_clone.clone();
            if src_clone != dst_clone {
                let meta = fs::metadata(&dst_path).ok();
                let written = WrittenNote {
                    modified: meta.as_ref().and_then(|m| m.modified().ok()),
                    len: meta
                        .as_ref()
                        .map_or(note.content.len() as u64, fs::Metadata::len),
                    note: note.clone(),
                };
                remove_cached_note_sync(&summary_cache, &link_index_cache, &src_clone);
                upsert_cached_summary_sync(&summary_cache, &link_index_cache, &written);
            }
            Ok(note)
        })
        .await
        .map_err(|_| "notes_move_join_failed".to_owned())??;
        if src_id != dst_id {
            let _ = self.events.send(WatchEvent::Moved {
                from_id: src_id,
                to_id: note.id.clone(),
                revision: note.revision.clone(),
            });
        } else if retitling {
            let _ = self.events.send(WatchEvent::Changed {
                id: src_id,
                revision: note.revision.clone(),
            });
        }
        Ok(MoveOutput { note })
    }

    async fn write(&self, input: WriteInput) -> Result<WriteOutput, String> {
        match input.action {
            WriteAction::Write => {
                if input.old_string.is_some()
                    || input.new_string.is_some()
                    || input.target_id.is_some()
                    || input.replace_all
                {
                    return Err(
                        "notes_write_unexpected_fields: use action='patch' for oldString/newString or action='move' for targetId"
                            .into(),
                    );
                }
                let raw_id = input.id.as_deref().map(str::trim).filter(|s| !s.is_empty());
                if raw_id.is_none() {
                    if input.expected_revision.is_some() {
                        return Err("notes_write_id_required_for_expected_revision".into());
                    }
                    let created = self
                        .create(CreateInput {
                            id: None,
                            title: input.title,
                            content: input.content,
                        })
                        .await?;
                    return Ok(WriteOutput::Created { note: created.note });
                }
                let id = raw_id.unwrap().to_owned();
                validate_id(&id)?;
                if let Some(ref content) = input.content
                    && content.len() > MAX_NOTE_BYTES
                {
                    return Err("notes_content_too_large".into());
                }
                let _guard = self.write_lock.lock().await;
                let dir = self.notes_dir.clone();
                let summary_cache = self.summary_cache.clone();
                let link_index_cache = self.link_index_cache.clone();
                let id_clone = id.clone();
                let title = input.title;
                let content = input.content;
                let expected = input.expected_revision;
                let outcome = tokio::task::spawn_blocking(move || {
                    ensure_dirs(&dir)?;
                    if let Some(current) = read_sync(&dir, &id_clone)?.note {
                        if let Some(exp) = expected
                            && exp != current.revision
                        {
                            return Ok::<_, String>(WriteOutput::Conflict { current });
                        }
                        let Some(next_content) = content else {
                            return Err("notes_write_content_required".into());
                        };
                        let written = write_note_with_meta_sync(&dir, &id_clone, &next_content)?;
                        upsert_cached_summary_sync(&summary_cache, &link_index_cache, &written);
                        Ok(WriteOutput::Updated { note: written.note })
                    } else {
                        if expected.is_some() {
                            return Ok(WriteOutput::NotFound);
                        }
                        let fallback_title = title
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or("Untitled");
                        let initial = content.unwrap_or_else(|| {
                            format!(
                                "# {fallback_title}

"
                            )
                        });
                        if initial.len() > MAX_NOTE_BYTES {
                            return Err("notes_content_too_large".into());
                        }
                        let written = write_note_with_meta_sync(&dir, &id_clone, &initial)?;
                        upsert_cached_summary_sync(&summary_cache, &link_index_cache, &written);
                        Ok(WriteOutput::Created { note: written.note })
                    }
                })
                .await
                .map_err(|_| "notes_write_join_failed".to_owned())??;
                if let WriteOutput::Created { ref note } | WriteOutput::Updated { ref note } =
                    outcome
                {
                    let _ = self.events.send(WatchEvent::Changed {
                        id: note.id.clone(),
                        revision: note.revision.clone(),
                    });
                }
                Ok(outcome)
            }
            WriteAction::Patch => {
                if input.content.is_some() || input.title.is_some() || input.target_id.is_some() {
                    return Err(
                        "notes_patch_unexpected_fields: action='patch' only accepts id, oldString, newString, replaceAll, and expectedRevision"
                            .into(),
                    );
                }
                let id = input
                    .id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "notes_patch_id_required".to_owned())?
                    .to_owned();
                let old_string = input
                    .old_string
                    .ok_or_else(|| "notes_patch_old_string_required".to_owned())?;
                let new_string = input
                    .new_string
                    .ok_or_else(|| "notes_patch_new_string_required".to_owned())?;
                let out = self
                    .patch(PatchInput {
                        id,
                        old_string,
                        new_string,
                        replace_all: input.replace_all,
                        expected_revision: input.expected_revision,
                    })
                    .await?;
                Ok(match out {
                    EditOutput::Updated { note } => WriteOutput::Patched { note },
                    EditOutput::Conflict { current } => WriteOutput::Conflict { current },
                    EditOutput::NotFound => WriteOutput::NotFound,
                })
            }
            WriteAction::Move => {
                if input.content.is_some()
                    || input.title.is_some()
                    || input.old_string.is_some()
                    || input.new_string.is_some()
                    || input.replace_all
                    || input.expected_revision.is_some()
                {
                    return Err(
                        "notes_move_unexpected_fields: action='move' only accepts id and targetId"
                            .into(),
                    );
                }
                let id = input
                    .id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "notes_move_id_required".to_owned())?
                    .to_owned();
                let target_id = input
                    .target_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "notes_move_target_id_required".to_owned())?
                    .to_owned();
                let out = self
                    .move_note(MoveInput {
                        id,
                        target_id,
                        title: None,
                    })
                    .await?;
                Ok(WriteOutput::Moved { note: out.note })
            }
        }
    }

    async fn create_folder(&self, input: CreateFolderInput) -> Result<CreateFolderOutput, String> {
        let clean = normalize_folder_path(&input.path)?;
        let _guard = self.write_lock.lock().await;
        let dir = self.notes_dir.clone();
        let path_clone = clean.clone();
        tokio::task::spawn_blocking(move || {
            let target = folder_path(&dir, &path_clone);
            fs::create_dir_all(&target).map_err(|e| format!("notes_mkdir_failed: {e}"))
        })
        .await
        .map_err(|_| "notes_create_folder_join_failed".to_owned())??;
        Ok(CreateFolderOutput { path: clean })
    }

    async fn delete_folder(&self, input: DeleteFolderInput) -> Result<DeleteFolderOutput, String> {
        if input.recursive && input.path.trim_start().starts_with('/') {
            return Err(format!("notes_invalid_folder: {}", input.path));
        }
        let clean = normalize_folder_path(&input.path)?;
        let _guard = self.write_lock.lock().await;
        let dir = self.notes_dir.clone();
        let cache = self.summary_cache.clone();
        let result = tokio::task::spawn_blocking(move || {
            let mut target = Dir::open_ambient_dir(dir, cap_std::ambient_authority())
                .map_err(|e| format!("notes_read_dir_failed: {e}"))?;
            for part in clean.split('/') {
                target = match target.open_dir_nofollow(part) {
                    Ok(child) => child,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                    Err(e) => return Err(format!("notes_invalid_folder: {clean}: {e}")),
                };
            }
            let mut ids = Vec::new();
            if input.recursive {
                collect_folder_notes(&target, Some(&clean), &mut ids)?;
                target
                    .remove_open_dir_all()
                    .map_err(|e| format!("notes_delete_failed: {e}"))?;
                let mut cache = cache.lock().expect("notes summary cache poisoned");
                for id in &ids {
                    cache.remove(id);
                }
            } else {
                target
                    .remove_open_dir()
                    .map_err(|e| format!("notes_folder_not_empty: {e}"))?;
            }
            Ok(Some((clean, ids)))
        })
        .await
        .map_err(|_| "notes_delete_folder_join_failed".to_owned())??;
        let Some((path, deleted_ids)) = result else {
            return Ok(DeleteFolderOutput { deleted: false });
        };
        for id in &deleted_ids {
            self.link_index_cache.remove_note(id);
        }
        let _ = self
            .events
            .send(WatchEvent::FolderDeleted { path, deleted_ids });
        Ok(DeleteFolderOutput { deleted: true })
    }

    async fn move_folder(&self, input: MoveFolderInput) -> Result<MoveFolderOutput, String> {
        let src = normalize_folder_path(&input.path)?;
        let dst = normalize_folder_path(&input.target_path)?;
        if dst == src || dst.starts_with(&format!("{src}/")) {
            return Err(format!(
                "notes_move_folder_invalid: cannot move `{src}` into `{dst}`"
            ));
        }
        let _guard = self.write_lock.lock().await;
        let dir = self.notes_dir.clone();
        let src_clone = src.clone();
        let dst_clone = dst.clone();
        let moved_notes = tokio::task::spawn_blocking(move || {
            let src_dir = folder_path(&dir, &src_clone);
            if !src_dir.is_dir() {
                return Err(format!("notes_folder_not_found: {src_clone}"));
            }
            let dst_dir = folder_path(&dir, &dst_clone);
            if is_canonical_descendant(&src_dir, &dst_dir, &dir) {
                return Err(format!(
                    "notes_move_folder_invalid: cannot move `{src_clone}` into `{dst_clone}`"
                ));
            }
            if dst_dir.exists() && !is_case_only_leaf_rename(&src_dir, &dst_dir) {
                return Err(format!(
                    "notes_folder_already_exists: target folder `{dst_clone}` already exists"
                ));
            }
            let mut moved = Vec::new();
            let mut stack = vec![(src_dir.clone(), String::new())];
            while let Some((cur_dir, rel_dir)) = stack.pop() {
                let entries =
                    fs::read_dir(&cur_dir).map_err(|e| format!("notes_read_dir_failed: {e}"))?;
                for entry in entries {
                    let entry = entry.map_err(|e| format!("notes_read_dir_failed: {e}"))?;
                    let file_name = entry.file_name();
                    let Some(name) = file_name.to_str().filter(|s| !s.starts_with('.')) else {
                        continue;
                    };
                    let child_path = entry.path();
                    let ft = entry
                        .file_type()
                        .map_err(|e| format!("notes_stat_failed: {e}"))?;
                    if ft.is_dir() {
                        let next_rel = if rel_dir.is_empty() {
                            name.to_owned()
                        } else {
                            format!("{rel_dir}/{name}")
                        };
                        normalize_folder_path(&format!("{dst_clone}/{next_rel}"))?;
                        stack.push((child_path, next_rel));
                    } else if ft.is_file()
                        && let Some(stem) = name.strip_suffix(".md")
                    {
                        let rel_id = if rel_dir.is_empty() {
                            stem.to_owned()
                        } else {
                            format!("{rel_dir}/{stem}")
                        };
                        let from_id = format!("{src_clone}/{rel_id}");
                        let to_id = format!("{dst_clone}/{rel_id}");
                        validate_id(&to_id)?;
                        let content = fs::read_to_string(&child_path)
                            .map_err(|e| format!("notes_read_failed: {e}"))?;
                        moved.push(MovedNoteRef {
                            from_id,
                            to_id,
                            revision: revision_of(&content),
                        });
                    }
                }
            }
            if let Some(parent) = dst_dir.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("notes_mkdir_failed: {e}"))?;
            }
            fs::rename(&src_dir, &dst_dir).map_err(|e| format!("notes_move_folder_failed: {e}"))?;
            Ok::<_, String>(moved)
        })
        .await
        .map_err(|_| "notes_move_folder_join_failed".to_owned())??;

        for item in &moved_notes {
            self.invalidate_summary(&item.from_id);
            self.invalidate_summary(&item.to_id);
        }
        let _ = self.events.send(WatchEvent::FolderMoved {
            from_path: src,
            to_path: dst.clone(),
            moved_notes: moved_notes.clone(),
        });
        Ok(MoveFolderOutput {
            path: dst,
            moved_notes,
        })
    }

    async fn delete(&self, id: &str) -> Result<DeleteOutput, String> {
        validate_id(id)?;
        let _guard = self.write_lock.lock().await;
        let dir = self.notes_dir.clone();
        let summary_cache = self.summary_cache.clone();
        let link_index_cache = self.link_index_cache.clone();
        let id_owned = id.to_owned();
        let deleted = tokio::task::spawn_blocking(move || {
            let path = note_path(&dir, &id_owned);
            match fs::remove_file(&path) {
                Ok(()) => {
                    remove_cached_note_sync(&summary_cache, &link_index_cache, &id_owned);
                    Ok(true)
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
                Err(err) => Err(format!("notes_delete_failed: {err}")),
            }
        })
        .await
        .map_err(|_| "notes_delete_join_failed".to_owned())??;
        if deleted {
            let _ = self.events.send(WatchEvent::Deleted { id: id.to_owned() });
        }
        Ok(DeleteOutput { deleted })
    }

    async fn store_asset(&self, input: StoreAssetInput) -> Result<StoreAssetOutput, String> {
        let mime = normalize_mime(&input.mime_type)?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(input.data_base64.trim())
            .map_err(|_| "notes_asset_invalid_base64".to_owned())?;
        if bytes.is_empty() {
            return Err("notes_asset_empty".into());
        }
        let ext = extension_for_mime(&mime, input.filename.as_deref());
        let hash = hex::encode(Sha256::digest(&bytes));
        let asset_id = format!("{hash}.{ext}");
        let byte_length = bytes.len() as u64;
        let dir = self.notes_dir.clone();
        let id_clone = asset_id.clone();
        let mime_clone = mime.clone();
        tokio::task::spawn_blocking(move || store_asset_sync(&dir, &id_clone, &mime_clone, &bytes))
            .await
            .map_err(|_| "notes_store_asset_join_failed".to_owned())??;
        let playback_url = file_url_for_path(&self.notes_dir.join("assets").join(&asset_id));
        Ok(StoreAssetOutput {
            uri: format!("note-asset://{asset_id}"),
            id: asset_id,
            mime_type: mime,
            byte_length,
            playback_url,
        })
    }

    async fn import_asset(&self, input: ImportAssetInput) -> Result<StoreAssetOutput, String> {
        let dir = self.notes_dir.clone();
        let raw_path = input.path;
        tokio::task::spawn_blocking(move || import_asset_sync(&dir, &raw_path))
            .await
            .map_err(|_| "notes_import_asset_join_failed".to_owned())?
    }

    async fn begin_asset_upload(
        &self,
        input: BeginAssetUploadInput,
    ) -> Result<BeginAssetUploadOutput, String> {
        let mime = normalize_mime(&input.mime_type)?;
        let ext = extension_for_mime(&mime, input.filename.as_deref());
        let upload_id = uuid::Uuid::now_v7().simple().to_string();
        let dir = self.notes_dir.clone();
        let tmp_name = format!(".upload-{upload_id}.tmp");
        let (tmp_path, file) = tokio::task::spawn_blocking(move || {
            let assets_dir = dir.join("assets");
            fs::create_dir_all(&assets_dir)
                .map_err(|e| format!("notes_assets_mkdir_failed: {e}"))?;
            let tmp_path = assets_dir.join(&tmp_name);
            let file = fs::File::create(&tmp_path)
                .map_err(|e| format!("notes_upload_create_failed: {e}"))?;
            Ok::<_, String>((tmp_path, file))
        })
        .await
        .map_err(|_| "notes_begin_upload_join_failed".to_owned())??;

        let now = Instant::now();
        let upload = Arc::new(Mutex::new(ActiveUpload {
            tmp_path,
            file: Some(file),
            mime,
            ext,
            hasher: Sha256::new(),
            bytes_written: 0,
            last_activity: now,
            committed: false,
        }));
        let mut evicted = Vec::new();
        let insert_res: Result<(), (String, Arc<Mutex<ActiveUpload>>)> = {
            let mut guard = self
                .active_uploads
                .lock()
                .map_err(|_| "notes_uploads_lock_poisoned".to_owned())?;
            let expired_ids: Vec<String> = guard
                .iter()
                .filter_map(|(id, entry)| {
                    entry
                        .try_lock()
                        .ok()
                        .filter(|u| {
                            now.saturating_duration_since(u.last_activity) >= UPLOAD_IDLE_TTL
                        })
                        .map(|_| id.clone())
                })
                .collect();
            for id in expired_ids {
                if let Some(stale) = guard.remove(&id) {
                    evicted.push(stale);
                }
            }
            if guard.len() >= MAX_ACTIVE_UPLOADS {
                Err(("notes_too_many_active_uploads".into(), upload))
            } else {
                guard.insert(upload_id.clone(), upload);
                Ok(())
            }
        };
        drop_uploads_off_thread(evicted);
        if let Err((err, rejected)) = insert_res {
            drop_uploads_off_thread(vec![rejected]);
            return Err(err);
        }
        Ok(BeginAssetUploadOutput {
            upload_id,
            max_chunk_bytes: MAX_UPLOAD_CHUNK_BYTES as u64,
        })
    }

    async fn append_asset_chunk(
        &self,
        input: AppendAssetChunkInput,
        resource_bytes: Option<Vec<u8>>,
    ) -> Result<AppendAssetChunkOutput, String> {
        let bytes = match (resource_bytes, input.data_base64) {
            (Some(raw), None) => raw,
            (None, Some(b64)) => base64::engine::general_purpose::STANDARD
                .decode(b64.trim())
                .map_err(|_| "notes_asset_invalid_base64".to_owned())?,
            (Some(_), Some(_)) => return Err("notes_asset_chunk_ambiguous_source".into()),
            (None, None) => return Err("notes_asset_chunk_missing_payload".into()),
        };
        if bytes.is_empty() {
            return Err("notes_asset_chunk_empty".into());
        }
        if bytes.len() > MAX_UPLOAD_CHUNK_BYTES {
            return Err("notes_asset_chunk_too_large".into());
        }
        let upload = {
            let guard = self
                .active_uploads
                .lock()
                .map_err(|_| "notes_uploads_lock_poisoned".to_owned())?;
            guard
                .get(&input.upload_id)
                .cloned()
                .ok_or_else(|| format!("notes_upload_not_found: {}", input.upload_id))?
        };
        let mut guard = upload.lock().await;
        if input.offset != guard.bytes_written {
            return Err(format!(
                "notes_upload_offset_mismatch: expected {}, got {}",
                guard.bytes_written, input.offset
            ));
        }
        let mut file = guard
            .file
            .take()
            .ok_or_else(|| "notes_upload_closed".to_owned())?;
        let chunk_len = bytes.len() as u64;
        let (file, write_res) = tokio::task::spawn_blocking(move || {
            let res = file
                .write_all(&bytes)
                .map_err(|e| format!("notes_upload_write_failed: {e}"));
            (file, res, bytes)
        })
        .await
        .map_err(|_| "notes_append_chunk_join_failed".to_owned())
        .map(|(f, r, b)| {
            if r.is_ok() {
                guard.hasher.update(&b);
            }
            (f, r)
        })?;
        if let Err(err) = write_res {
            // Invalidate the upload so a partial write can never be appended to or committed.
            let removed = self
                .active_uploads
                .lock()
                .ok()
                .and_then(|mut map| map.remove(&input.upload_id));
            drop(guard);
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn_blocking(move || {
                    drop(file);
                    drop(removed);
                });
            }
            return Err(err);
        }
        guard.file = Some(file);
        guard.bytes_written = guard.bytes_written.saturating_add(chunk_len);
        guard.last_activity = Instant::now();
        Ok(AppendAssetChunkOutput {
            upload_id: input.upload_id,
            received_bytes: guard.bytes_written,
        })
    }

    async fn finish_asset_upload(&self, upload_id: &str) -> Result<StoreAssetOutput, String> {
        let upload = {
            let mut guard = self
                .active_uploads
                .lock()
                .map_err(|_| "notes_uploads_lock_poisoned".to_owned())?;
            guard
                .remove(upload_id)
                .ok_or_else(|| format!("notes_upload_not_found: {upload_id}"))?
        };
        let mut guard = upload.lock().await;
        if guard.bytes_written == 0 {
            return Err("notes_asset_empty".into());
        }
        let file = guard
            .file
            .take()
            .ok_or_else(|| "notes_upload_closed".to_owned())?;
        let tmp_path = guard.tmp_path.clone();
        let mime = guard.mime.clone();
        let ext = guard.ext.clone();
        let byte_length = guard.bytes_written;
        let hash = hex::encode(std::mem::take(&mut guard.hasher).finalize());
        let asset_id = format!("{hash}.{ext}");
        let dir = self.notes_dir.clone();
        let id_clone = asset_id.clone();
        let mime_clone = mime.clone();
        let final_path = tokio::task::spawn_blocking(move || {
            file.sync_all()
                .map_err(|e| format!("notes_upload_sync_failed: {e}"))?;
            drop(file);
            let assets_dir = dir.join("assets");
            let final_path = assets_dir.join(&id_clone);
            commit_asset_file(&tmp_path, &final_path, "notes_upload_rename_failed")?;
            let mime_path = assets_dir.join(format!("{id_clone}.mime"));
            if !mime_path.exists() {
                write_atomic(&mime_path, mime_clone.as_bytes())?;
            }
            Ok::<_, String>(final_path)
        })
        .await
        .map_err(|_| "notes_finish_upload_join_failed".to_owned())??;
        guard.committed = true;
        Ok(StoreAssetOutput {
            uri: format!("note-asset://{asset_id}"),
            id: asset_id,
            mime_type: mime,
            byte_length,
            playback_url: file_url_for_path(&final_path),
        })
    }

    async fn abort_asset_upload(&self, upload_id: &str) -> Result<AbortAssetUploadOutput, String> {
        let removed = {
            let mut guard = self
                .active_uploads
                .lock()
                .map_err(|_| "notes_uploads_lock_poisoned".to_owned())?;
            guard.remove(upload_id)
        };
        let Some(entry) = removed else {
            return Ok(AbortAssetUploadOutput { aborted: false });
        };
        let (file, unlink_path) = {
            let mut guard = entry.lock().await;
            let file = guard.file.take();
            let path = (!guard.committed).then(|| std::mem::take(&mut guard.tmp_path));
            guard.committed = true;
            (file, path)
        };
        let _ = tokio::task::spawn_blocking(move || {
            drop(file);
            if let Some(path) = unlink_path
                && !path.as_os_str().is_empty()
            {
                let _ = fs::remove_file(path);
            }
        })
        .await;
        Ok(AbortAssetUploadOutput { aborted: true })
    }

    async fn read_asset(&self, id: &str) -> Result<ReadAssetOutput, String> {
        validate_asset_id(id)?;
        let dir = self.notes_dir.clone();
        let id_owned = id.to_owned();
        tokio::task::spawn_blocking(move || read_asset_sync(&dir, &id_owned))
            .await
            .map_err(|_| "notes_read_asset_join_failed".to_owned())?
    }

    async fn read_asset_chunk(
        &self,
        input: ReadAssetChunkInput,
    ) -> Result<ReadAssetChunkOutput, String> {
        let clean = input
            .id
            .trim()
            .strip_prefix("note-asset://")
            .unwrap_or(input.id.trim());
        validate_asset_id(clean)?;
        let dir = self.notes_dir.clone();
        let id_owned = clean.to_owned();
        let offset = input.offset;
        let length = input
            .length
            .map(|l| usize::try_from(l).unwrap_or(MAX_READ_CHUNK_BYTES))
            .unwrap_or(DEFAULT_READ_CHUNK_BYTES)
            .clamp(1, MAX_READ_CHUNK_BYTES);
        tokio::task::spawn_blocking(move || read_asset_chunk_sync(&dir, &id_owned, offset, length))
            .await
            .map_err(|_| "notes_read_asset_chunk_join_failed".to_owned())?
    }

    async fn resolve_asset(&self, id: &str) -> Result<ResolveAssetOutput, String> {
        let clean = id.trim().strip_prefix("note-asset://").unwrap_or(id.trim());
        validate_asset_id(clean)?;
        let dir = self.notes_dir.clone();
        let id_owned = clean.to_owned();
        tokio::task::spawn_blocking(move || resolve_asset_sync(&dir, &id_owned))
            .await
            .map_err(|_| "notes_resolve_asset_join_failed".to_owned())?
    }

    async fn list_assets(&self) -> Result<ListAssetsOutput, String> {
        let dir = self.notes_dir.clone();
        let cache = self.summary_cache.clone();
        tokio::task::spawn_blocking(move || list_assets_sync(&dir, &cache))
            .await
            .map_err(|_| "notes_list_assets_join_failed".to_owned())?
    }

    async fn delete_assets(&self, input: DeleteAssetsInput) -> Result<DeleteAssetsOutput, String> {
        if !input.unreferenced_only && input.ids.is_empty() {
            return Ok(DeleteAssetsOutput {
                deleted_ids: Vec::new(),
                reclaimed_bytes: 0,
            });
        }
        for id in &input.ids {
            validate_asset_id(id)?;
        }
        let _guard = self.write_lock.lock().await;
        let dir = self.notes_dir.clone();
        let cache = self.summary_cache.clone();
        tokio::task::spawn_blocking(move || delete_assets_sync(&dir, &cache, input))
            .await
            .map_err(|_| "notes_delete_assets_join_failed".to_owned())?
    }

    async fn watch(&self, context: &Context) -> Result<(), String> {
        let mut rx = self.events.subscribe();
        loop {
            tokio::select! {
                biased;
                () = context.scope().cancellation.cancelled() => break,
                () = self.stopping.cancelled() => break,
                msg = rx.recv() => {
                    match msg {
                        Ok(event) => {
                            let val = serde_json::to_value(&event)
                                .map_err(|e| format!("notes_watch_encode: {e}"))?;
                            context.emit(val).await.map_err(|e| format!("notes_watch_emit: {e}"))?;
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }
        Ok(())
    }
}

fn ensure_dirs(notes_dir: &Path) -> Result<(), String> {
    fs::create_dir_all(notes_dir.join("assets")).map_err(|e| format!("notes_mkdir_failed: {e}"))
}

fn validate_segment(seg: &str) -> Result<(), String> {
    if seg.is_empty()
        || seg.len() > 128
        || seg == "."
        || seg == ".."
        || seg.starts_with('.')
        || seg.ends_with('.')
        || seg.trim() != seg
        || seg.chars().any(|c| {
            matches!(
                c,
                '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*' | '\0'
            ) || c.is_control()
        })
    {
        return Err(format!("notes_invalid_path_segment: {seg}"));
    }
    // Enforce single plain path component across platforms (blocks Windows drive prefixes).
    let mut comps = Path::new(seg).components();
    if !matches!(
        (comps.next(), comps.next()),
        (Some(std::path::Component::Normal(_)), None)
    ) {
        return Err(format!("notes_invalid_path_segment: {seg}"));
    }
    Ok(())
}

fn note_uri(id: &str) -> String {
    let mut out = String::with_capacity(7 + id.len());
    out.push_str("note://");
    for ch in id.chars() {
        match ch {
            '%' => out.push_str("%25"),
            '#' => out.push_str("%23"),
            '?' => out.push_str("%3F"),
            ' ' => out.push_str("%20"),
            '(' => out.push_str("%28"),
            ')' => out.push_str("%29"),
            c if c.is_whitespace() => {
                let mut buf = [0u8; 4];
                for b in c.encode_utf8(&mut buf).as_bytes() {
                    out.push_str(&format!("%{b:02X}"));
                }
            }
            _ => out.push(ch),
        }
    }
    out
}

fn validate_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > 512 || id.starts_with('/') || id.ends_with('/') {
        return Err(format!("notes_invalid_id: {id}"));
    }
    let segments: Vec<&str> = id.split('/').collect();
    if segments.is_empty() || segments.len() > 8 {
        return Err(format!("notes_invalid_id: {id}"));
    }
    // Root directory `assets/` holds managed media; single-segment `assets` (`assets.md`) remains valid.
    if segments.len() > 1 && segments[0].eq_ignore_ascii_case("assets") {
        return Err(format!("notes_invalid_id: reserved prefix in {id}"));
    }
    for seg in segments {
        validate_segment(seg).map_err(|_| format!("notes_invalid_id: {id}"))?;
    }
    Ok(())
}

fn normalize_folder_path(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_matches('/');
    if trimmed.is_empty() || trimmed.len() > 512 {
        return Err(format!("notes_invalid_folder: {raw}"));
    }
    let segments: Vec<&str> = trimmed.split('/').collect();
    if segments.len() > 7 {
        return Err(format!("notes_invalid_folder: {raw}"));
    }
    if segments[0].eq_ignore_ascii_case("assets") {
        return Err(format!("notes_invalid_folder: reserved name {raw}"));
    }
    for seg in &segments {
        validate_segment(seg).map_err(|_| format!("notes_invalid_folder: {raw}"))?;
    }
    Ok(segments.join("/"))
}

pub(crate) fn leaf_names_case_fold_equal(src: &Path, dst: &Path) -> bool {
    let (Some(src_name), Some(dst_name)) = (
        src.file_name().and_then(|n| n.to_str()),
        dst.file_name().and_then(|n| n.to_str()),
    ) else {
        return false;
    };
    src_name != dst_name && src_name.to_lowercase() == dst_name.to_lowercase()
}

/// Returns `true` when `src` and `dst` share the same exact parent spelling,
/// differ only in leaf name casing, are not symlinks, and resolve to the
/// exact same on-disk entry (a case-only leaf rename on a case-insensitive
/// filesystem such as NTFS or APFS).
pub(crate) fn is_case_only_leaf_rename(src: &Path, dst: &Path) -> bool {
    src != dst
        && src.parent() == dst.parent()
        && leaf_names_case_fold_equal(src, dst)
        && fs::symlink_metadata(src).is_ok_and(|m| !m.file_type().is_symlink())
        && fs::symlink_metadata(dst).is_ok_and(|m| !m.file_type().is_symlink())
        && matches!(
            (fs::canonicalize(src), fs::canonicalize(dst)),
            (Ok(a), Ok(b)) if a == b
        )
}

fn is_canonical_descendant(src: &Path, dst: &Path, root: &Path) -> bool {
    let Ok(src_canon) = fs::canonicalize(src) else {
        return false;
    };
    let mut cur = dst.parent();
    while let Some(ancestor) = cur {
        if ancestor == root {
            break;
        }
        if let Ok(canon) = fs::canonicalize(ancestor)
            && canon == src_canon
        {
            return true;
        }
        cur = ancestor.parent();
    }
    false
}

fn folder_path(notes_dir: &Path, folder: &str) -> PathBuf {
    let mut out = notes_dir.to_path_buf();
    for seg in folder.split('/') {
        out.push(seg);
    }
    out
}

fn collect_folder_notes(
    dir: &Dir,
    prefix: Option<&str>,
    ids: &mut Vec<String>,
) -> Result<(), String> {
    for entry in dir
        .entries()
        .map_err(|e| format!("notes_read_dir_failed: {e}"))?
    {
        let entry = entry.map_err(|e| format!("notes_read_dir_failed: {e}"))?;
        let kind = entry
            .file_type()
            .map_err(|e| format!("notes_stat_failed: {e}"))?;
        let name = entry.file_name();
        if kind.is_symlink() {
            return Err(format!("notes_invalid_folder: symlink {name:?}"));
        }
        let visible = prefix.zip(name.to_str().filter(|s| !s.starts_with('.')));
        if kind.is_dir() {
            let child = dir
                .open_dir_nofollow(name.as_os_str())
                .map_err(|e| format!("notes_read_dir_failed: {e}"))?;
            let path = visible.map(|(parent, leaf)| format!("{parent}/{leaf}"));
            collect_folder_notes(&child, path.as_deref(), ids)?;
        } else if kind.is_file()
            && let Some((parent, leaf)) = visible
            && let Some(stem) = leaf.strip_suffix(".md")
        {
            let id = format!("{parent}/{stem}");
            if validate_id(&id).is_ok() {
                ids.push(id);
            }
        }
    }
    Ok(())
}

fn validate_asset_id(id: &str) -> Result<(), String> {
    let Some((stem, ext)) = id.split_once('.') else {
        return Err(format!("notes_invalid_asset_id: {id}"));
    };
    if stem.len() != 64
        || !stem.bytes().all(|b| b.is_ascii_hexdigit())
        || ext.is_empty()
        || ext.len() > 12
        || !ext.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return Err(format!("notes_invalid_asset_id: {id}"));
    }
    Ok(())
}

fn normalize_mime(raw: &str) -> Result<String, String> {
    let clean = raw.trim().to_ascii_lowercase();
    let Some((top, sub)) = clean.split_once('/') else {
        return Err(format!("notes_invalid_mime: {raw}"));
    };
    if top.is_empty() || sub.is_empty() || clean.len() > 128 {
        return Err(format!("notes_invalid_mime: {raw}"));
    }
    Ok(clean)
}

fn extension_for_mime(mime: &str, filename: Option<&str>) -> String {
    match mime {
        "image/png" => "png".into(),
        "image/jpeg" | "image/jpg" => "jpg".into(),
        "image/webp" => "webp".into(),
        "image/gif" => "gif".into(),
        "image/svg+xml" => "svg".into(),
        "video/mp4" => "mp4".into(),
        "video/x-m4v" => "m4v".into(),
        "video/quicktime" => "mov".into(),
        "video/webm" => "webm".into(),
        "video/ogg" => "ogv".into(),
        "video/x-matroska" => "mkv".into(),
        "audio/mpeg" => "mp3".into(),
        "audio/wav" => "wav".into(),
        "application/pdf" => "pdf".into(),
        _ => filename
            .and_then(|name| Path::new(name).extension().and_then(|e| e.to_str()))
            .map(|e| e.to_ascii_lowercase())
            .filter(|e| {
                !e.is_empty() && e.len() <= 10 && e.bytes().all(|b| b.is_ascii_alphanumeric())
            })
            .unwrap_or_else(|| "bin".into()),
    }
}

fn mime_for_extension(ext: &str) -> &'static str {
    match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "mp4" => "video/mp4",
        "m4v" => "video/x-m4v",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "ogv" => "video/ogg",
        "mkv" => "video/x-matroska",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

fn note_path(notes_dir: &Path, id: &str) -> PathBuf {
    let mut out = notes_dir.to_path_buf();
    let mut parts = id.split('/').peekable();
    while let Some(seg) = parts.next() {
        if parts.peek().is_none() {
            out.push(format!("{seg}.md"));
        } else {
            out.push(seg);
        }
    }
    out
}

fn revision_of(content: &str) -> String {
    hex::encode(Sha256::digest(content.as_bytes()))
}

fn mtime_ms(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("notes_mkdir_failed: {e}"))?;
    }
    let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4().simple()));
    let mut file = fs::File::create(&tmp).map_err(|e| format!("notes_tmp_create_failed: {e}"))?;
    if let Err(e) = file.write_all(bytes) {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(format!("notes_tmp_write_failed: {e}"));
    }
    if let Err(e) = file.sync_all() {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(format!("notes_tmp_sync_failed: {e}"));
    }
    drop(file);
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("notes_rename_failed: {e}")
    })
}

fn write_note_with_meta_sync(
    notes_dir: &Path,
    id: &str,
    content: &str,
) -> Result<WrittenNote, String> {
    let path = note_path(notes_dir, id);
    write_atomic(&path, content.as_bytes())?;
    let meta = fs::metadata(&path).map_err(|e| format!("notes_stat_failed: {e}"))?;
    let title = extract_title(content, "Untitled");
    let modified = meta.modified().ok();
    let len = meta.len();
    Ok(WrittenNote {
        note: NoteDocument {
            id: id.to_owned(),
            title,
            uri: note_uri(id),
            content: content.to_owned(),
            revision: revision_of(content),
            updated_at: mtime_ms(&meta),
        },
        modified,
        len,
    })
}

fn write_note_sync(notes_dir: &Path, id: &str, content: &str) -> Result<NoteDocument, String> {
    write_note_with_meta_sync(notes_dir, id, content).map(|w| w.note)
}

fn read_sync(notes_dir: &Path, id: &str) -> Result<ReadOutput, String> {
    let path = note_path(notes_dir, id);
    let content = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ReadOutput {
                note: None,
                outline: None,
                total_lines: None,
                start_line: None,
                end_line: None,
            });
        }
        Err(err) => return Err(format!("notes_read_failed: {err}")),
    };
    let meta = fs::metadata(&path).map_err(|e| format!("notes_stat_failed: {e}"))?;
    let title = extract_title(&content, "Untitled");
    Ok(ReadOutput {
        note: Some(NoteDocument {
            id: id.to_owned(),
            title,
            uri: note_uri(id),
            revision: revision_of(&content),
            content,
            updated_at: mtime_ms(&meta),
        }),
        outline: None,
        total_lines: None,
        start_line: None,
        end_line: None,
    })
}

fn scan_dir_recursive(
    dir: &Path,
    prefix: &str,
    depth: usize,
    snapshot: &BTreeMap<String, Arc<CachedSummary>>,
    next_cache: &mut BTreeMap<String, Arc<CachedSummary>>,
    folders: &mut BTreeSet<String>,
) -> Result<(), String> {
    if depth > 7 {
        return Ok(());
    }
    let entries = fs::read_dir(dir).map_err(|e| format!("notes_readdir_failed: {e}"))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let Ok(fs_meta) = fs::metadata(&path) else {
            continue;
        };
        if fs_meta.is_dir() {
            if depth == 0 && name.eq_ignore_ascii_case("assets") {
                continue;
            }
            if validate_segment(name).is_err() {
                continue;
            }
            let rel_folder = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}/{name}")
            };
            folders.insert(rel_folder.clone());
            scan_dir_recursive(&path, &rel_folder, depth + 1, snapshot, next_cache, folders)?;
            continue;
        }
        if !fs_meta.is_file() {
            continue;
        }
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if ext != "md" {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let id = if prefix.is_empty() {
            stem.to_owned()
        } else {
            format!("{prefix}/{stem}")
        };
        if validate_id(&id).is_err() {
            continue;
        }
        let modified = fs_meta.modified().ok();
        let len = fs_meta.len();
        let cached = match snapshot.get(&id) {
            Some(hit) if hit.modified == modified && hit.len == len => Arc::clone(hit),
            _ => {
                let Ok(content) = fs::read_to_string(&path) else {
                    continue;
                };
                build_cached_summary(&id, &content, modified, len, mtime_ms(&fs_meta))
            }
        };
        next_cache.insert(id, cached);
    }
    Ok(())
}

pub(crate) fn scan_summaries_snapshot(
    notes_dir: &Path,
    cache: &std::sync::Mutex<SummaryMap>,
) -> Result<(SummaryMap, Vec<String>), String> {
    ensure_dirs(notes_dir)?;
    let snapshot = cache.lock().map(|g| g.clone()).unwrap_or_default();
    let mut next_cache: BTreeMap<String, Arc<CachedSummary>> = BTreeMap::new();
    let mut folders = BTreeSet::new();
    scan_dir_recursive(notes_dir, "", 0, &snapshot, &mut next_cache, &mut folders)?;
    Ok((next_cache, folders.into_iter().collect()))
}

fn scan_summaries_sync(
    notes_dir: &Path,
    cache: &std::sync::Mutex<SummaryMap>,
) -> Result<(SummaryMap, Vec<String>), String> {
    let (next_cache, folders) = scan_summaries_snapshot(notes_dir, cache)?;
    if let Ok(mut guard) = cache.lock() {
        *guard = next_cache.clone();
    }
    Ok((next_cache, folders))
}

fn build_list_output(
    summaries: &SummaryMap,
    folders: Vec<String>,
    query: Option<&str>,
) -> ListOutput {
    let mut notes: Vec<NoteSummary> = summaries
        .values()
        .filter(|cached| match query {
            Some(q) if !q.is_empty() => cached.search_haystack.contains(q),
            _ => true,
        })
        .map(|cached| cached.summary.clone())
        .collect();
    notes.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    ListOutput {
        notes,
        folders,
        root_id: None,
    }
}

fn extract_asset_refs(content: &str) -> Vec<String> {
    const PREFIX: &str = "note-asset://";
    let mut refs = BTreeSet::new();
    let mut rest = content;
    while let Some(idx) = rest.find(PREFIX) {
        rest = &rest[idx + PREFIX.len()..];
        let end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '.'))
            .unwrap_or(rest.len());
        let candidate = &rest[..end];
        if validate_asset_id(candidate).is_ok() {
            refs.insert(candidate.to_owned());
        }
        rest = &rest[end..];
    }
    refs.into_iter().collect()
}

fn list_assets_sync(
    notes_dir: &Path,
    cache: &std::sync::Mutex<BTreeMap<String, Arc<CachedSummary>>>,
) -> Result<ListAssetsOutput, String> {
    let (summaries, _) = scan_summaries_sync(notes_dir, cache)?;
    let mut refs_by_asset: BTreeMap<String, Vec<NoteAssetRef>> = BTreeMap::new();
    for cached in summaries.values() {
        for asset_id in &cached.asset_refs {
            refs_by_asset
                .entry(asset_id.clone())
                .or_default()
                .push(NoteAssetRef {
                    id: cached.summary.id.clone(),
                    title: cached.summary.title.clone(),
                });
        }
    }
    for list in refs_by_asset.values_mut() {
        list.sort_by(|a, b| a.title.cmp(&b.title).then_with(|| a.id.cmp(&b.id)));
    }

    let assets_dir = notes_dir.join("assets");
    if !assets_dir.exists() {
        return Ok(ListAssetsOutput {
            assets: Vec::new(),
            total_bytes: 0,
            unreferenced_bytes: 0,
            unreferenced_count: 0,
        });
    }
    let entries =
        fs::read_dir(&assets_dir).map_err(|e| format!("notes_assets_readdir_failed: {e}"))?;
    let mut assets = Vec::new();
    let mut total_bytes = 0u64;
    let mut unreferenced_bytes = 0u64;
    let mut unreferenced_count = 0u64;

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if validate_asset_id(name).is_err() {
            continue;
        }
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        let byte_length = meta.len();
        let mime_path = assets_dir.join(format!("{name}.mime"));
        let mime_type = fs::read_to_string(&mime_path)
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
                mime_for_extension(ext).to_owned()
            });
        let referenced_by = refs_by_asset.remove(name).unwrap_or_default();
        total_bytes = total_bytes.saturating_add(byte_length);
        if referenced_by.is_empty() {
            unreferenced_bytes = unreferenced_bytes.saturating_add(byte_length);
            unreferenced_count += 1;
        }
        assets.push(NoteAssetInfo {
            id: name.to_owned(),
            uri: format!("note-asset://{name}"),
            mime_type,
            byte_length,
            updated_at: mtime_ms(&meta),
            referenced_by,
        });
    }

    assets.sort_by(|a, b| {
        b.byte_length
            .cmp(&a.byte_length)
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.id.cmp(&b.id))
    });

    Ok(ListAssetsOutput {
        assets,
        total_bytes,
        unreferenced_bytes,
        unreferenced_count,
    })
}

/// Strict reference scan used before destructive unreferenced-only deletion.
/// Unlike `scan_summaries_sync`, any unreadable directory entry or `.md` file
/// aborts with an error rather than treating unreadable notes as zero references.
fn collect_referenced_asset_ids_strict_dir(
    dir: &Path,
    prefix: &str,
    depth: usize,
    referenced: &mut BTreeSet<String>,
) -> Result<(), String> {
    if depth > 7 {
        return Ok(());
    }
    let entries = fs::read_dir(dir).map_err(|e| format!("notes_asset_scan_failed: {e}"))?;
    for entry_res in entries {
        let entry = entry_res.map_err(|e| format!("notes_asset_scan_failed: {e}"))?;
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let meta = fs::metadata(&path).map_err(|e| format!("notes_asset_scan_failed: {e}"))?;
        if meta.is_dir() {
            if depth == 0 && name.eq_ignore_ascii_case("assets") {
                continue;
            }
            if validate_segment(name).is_err() {
                continue;
            }
            let rel = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}/{name}")
            };
            collect_referenced_asset_ids_strict_dir(&path, &rel, depth + 1, referenced)?;
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if ext != "md" {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let id = if prefix.is_empty() {
            stem.to_owned()
        } else {
            format!("{prefix}/{stem}")
        };
        if validate_id(&id).is_err() {
            continue;
        }
        let content =
            fs::read_to_string(&path).map_err(|e| format!("notes_asset_scan_failed: {id}: {e}"))?;
        for asset_id in extract_asset_refs(&content) {
            referenced.insert(asset_id);
        }
    }
    Ok(())
}

fn collect_referenced_asset_ids_strict(notes_dir: &Path) -> Result<BTreeSet<String>, String> {
    ensure_dirs(notes_dir)?;
    let mut referenced = BTreeSet::new();
    collect_referenced_asset_ids_strict_dir(notes_dir, "", 0, &mut referenced)?;
    Ok(referenced)
}

fn delete_assets_sync(
    notes_dir: &Path,
    _cache: &std::sync::Mutex<BTreeMap<String, Arc<CachedSummary>>>,
    input: DeleteAssetsInput,
) -> Result<DeleteAssetsOutput, String> {
    if input.ids.is_empty() {
        return Ok(DeleteAssetsOutput {
            deleted_ids: Vec::new(),
            reclaimed_bytes: 0,
        });
    }

    let mut unique = BTreeSet::new();
    let candidate_ids: Vec<String> = input
        .ids
        .into_iter()
        .filter(|id| unique.insert(id.clone()))
        .collect();

    let target_ids: Vec<String> = if input.unreferenced_only {
        let referenced = collect_referenced_asset_ids_strict(notes_dir)?;
        candidate_ids
            .into_iter()
            .filter(|id| !referenced.contains(id))
            .collect()
    } else {
        candidate_ids
    };

    let assets_dir = notes_dir.join("assets");
    let mut deleted_ids = Vec::new();
    let mut reclaimed_bytes = 0u64;

    for id in target_ids {
        let asset_path = assets_dir.join(&id);
        let meta = match fs::metadata(&asset_path) {
            Ok(meta) if meta.is_file() => meta,
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("notes_asset_stat_failed: {e}")),
        };
        let size = meta.len();

        // Remove the .mime sidecar first so a read-only/locked sidecar fails cleanly
        // without leaving an orphan sidecar or miscounting reclaimed bytes.
        let mime_path = assets_dir.join(format!("{id}.mime"));
        let mut mime_reclaimed = 0u64;
        match fs::metadata(&mime_path) {
            Ok(mime_meta) if mime_meta.is_file() => match fs::remove_file(&mime_path) {
                Ok(()) => {
                    mime_reclaimed = mime_meta.len();
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("notes_asset_sidecar_delete_failed: {e}")),
            },
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("notes_asset_sidecar_stat_failed: {e}")),
        }

        match fs::remove_file(&asset_path) {
            Ok(()) => {
                reclaimed_bytes = reclaimed_bytes
                    .saturating_add(size)
                    .saturating_add(mime_reclaimed);
                deleted_ids.push(id);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                reclaimed_bytes = reclaimed_bytes.saturating_add(mime_reclaimed);
            }
            Err(e) => return Err(format!("notes_asset_delete_failed: {e}")),
        }
    }

    Ok(DeleteAssetsOutput {
        deleted_ids,
        reclaimed_bytes,
    })
}

fn decode_import_source_path(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file:"))
    {
        let parsed = url::Url::parse(trimmed)
            .map_err(|_| "notes_import_asset_invalid_file_url".to_owned())?;
        return parsed
            .to_file_path()
            .map_err(|()| "notes_import_asset_requires_absolute_path".to_owned());
    }
    Ok(PathBuf::from(trimmed))
}

fn import_mime_for_extension(ext: &str) -> Option<&'static str> {
    match ext.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "svg" => Some("image/svg+xml"),
        "avif" => Some("image/avif"),
        "bmp" => Some("image/bmp"),
        "mp4" | "m4v" => Some("video/mp4"),
        "mov" => Some("video/quicktime"),
        "webm" => Some("video/webm"),
        "ogv" => Some("video/ogg"),
        "mkv" => Some("video/x-matroska"),
        _ => None,
    }
}

fn dir_has_any_file(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() || (path.is_dir() && dir_has_any_file(&path)) {
            return true;
        }
    }
    false
}

fn migrate_legacy_dir_once(legacy_dir: &Path, notes_dir: &Path) -> Result<(), String> {
    if !legacy_dir.is_dir() {
        return Ok(());
    }
    if notes_dir.exists() {
        if dir_has_any_file(notes_dir) {
            return Ok(());
        }
        fs::remove_dir_all(notes_dir)
            .map_err(|e| format!("notes_migrate_clear_empty_target_failed: {e}"))?;
    }
    if let Some(parent) = notes_dir.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("notes_migrate_parent_failed: {e}"))?;
    }
    fs::rename(legacy_dir, notes_dir).map_err(|e| format!("notes_migrate_rename_failed: {e}"))
}

fn import_asset_sync(notes_dir: &Path, raw_path: &str) -> Result<StoreAssetOutput, String> {
    let src = decode_import_source_path(raw_path)?;
    if !src.is_absolute() {
        return Err("notes_import_asset_requires_absolute_path".into());
    }
    let canonical =
        fs::canonicalize(&src).map_err(|e| format!("notes_import_asset_missing: {e}"))?;
    let meta = fs::metadata(&canonical).map_err(|e| format!("notes_import_asset_stat: {e}"))?;
    if !meta.is_file() {
        return Err("notes_import_asset_not_a_file".into());
    }
    let ext = canonical
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .ok_or_else(|| "notes_import_asset_unsupported_type".to_owned())?;
    let mime = import_mime_for_extension(&ext)
        .ok_or_else(|| "notes_import_asset_unsupported_type".to_owned())?;
    let byte_length = meta.len();
    if byte_length == 0 {
        return Err("notes_asset_empty".into());
    }
    let assets_dir = notes_dir.join("assets");
    fs::create_dir_all(&assets_dir).map_err(|e| format!("notes_assets_mkdir_failed: {e}"))?;
    let tmp_path = assets_dir.join(format!(".import-{}.tmp", uuid::Uuid::now_v7().simple()));
    let mut reader = fs::File::open(&canonical).map_err(|e| format!("notes_import_open: {e}"))?;
    let mut writer =
        fs::File::create(&tmp_path).map_err(|e| format!("notes_import_create: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = std::io::Read::read(&mut reader, &mut buf)
            .map_err(|e| format!("notes_import_read: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        writer
            .write_all(&buf[..n])
            .map_err(|e| format!("notes_import_write: {e}"))?;
    }
    writer
        .sync_all()
        .map_err(|e| format!("notes_import_sync: {e}"))?;
    drop(writer);
    let hash = hex::encode(hasher.finalize());
    let asset_id = format!("{hash}.{ext}");
    let final_path = assets_dir.join(&asset_id);
    commit_asset_file(&tmp_path, &final_path, "notes_import_rename")?;
    let mime_path = assets_dir.join(format!("{asset_id}.mime"));
    if !mime_path.exists() {
        write_atomic(&mime_path, mime.as_bytes())?;
    }
    Ok(StoreAssetOutput {
        uri: format!("note-asset://{asset_id}"),
        id: asset_id,
        mime_type: mime.to_owned(),
        byte_length,
        playback_url: file_url_for_path(&final_path),
    })
}

fn commit_asset_file(tmp_path: &Path, final_path: &Path, err_code: &str) -> Result<(), String> {
    if final_path.is_file() {
        let _ = fs::remove_file(tmp_path);
        return Ok(());
    }
    match fs::rename(tmp_path, final_path) {
        Ok(()) => Ok(()),
        Err(_) if final_path.is_file() => {
            let _ = fs::remove_file(tmp_path);
            Ok(())
        }
        Err(err) => {
            let _ = fs::remove_file(tmp_path);
            Err(format!("{err_code}: {err}"))
        }
    }
}

fn file_url_for_path(path: &Path) -> Option<String> {
    url::Url::from_file_path(path).ok().map(String::from)
}

fn store_asset_sync(
    notes_dir: &Path,
    asset_id: &str,
    mime: &str,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    let assets_dir = notes_dir.join("assets");
    fs::create_dir_all(&assets_dir).map_err(|e| format!("notes_assets_mkdir_failed: {e}"))?;
    let asset_path = assets_dir.join(asset_id);
    if !asset_path.exists() {
        write_atomic(&asset_path, bytes)?;
    }
    let mime_path = assets_dir.join(format!("{asset_id}.mime"));
    if !mime_path.exists() {
        let _ = write_atomic(&mime_path, mime.as_bytes());
    }
    Ok(asset_path)
}

fn resolve_asset_sync(notes_dir: &Path, asset_id: &str) -> Result<ResolveAssetOutput, String> {
    let asset_path = notes_dir.join("assets").join(asset_id);
    let meta = match fs::metadata(&asset_path) {
        Ok(m) if m.is_file() => m,
        Ok(_) => return Ok(ResolveAssetOutput { asset: None }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ResolveAssetOutput { asset: None });
        }
        Err(err) => return Err(format!("notes_resolve_asset_stat_failed: {err}")),
    };
    let mime_path = notes_dir.join("assets").join(format!("{asset_id}.mime"));
    let mime_type = fs::read_to_string(&mime_path)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            mime_for_extension(asset_id.rsplit_once('.').map_or("", |(_, e)| e)).to_owned()
        });
    Ok(ResolveAssetOutput {
        asset: Some(ResolvedAsset {
            id: asset_id.to_owned(),
            uri: format!("note-asset://{asset_id}"),
            mime_type,
            byte_length: meta.len(),
            playback_url: file_url_for_path(&asset_path)
                .ok_or_else(|| "notes_resolve_asset_url_invalid".to_owned())?,
        }),
    })
}

fn sweep_stale_temp_assets(notes_dir: &Path) {
    let assets_dir = notes_dir.join("assets");
    let Ok(entries) = fs::read_dir(&assets_dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !(name.starts_with(".upload-") || name.starts_with(".import-"))
            || !name.ends_with(".tmp")
        {
            continue;
        }
        let stale = fs::metadata(&path)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|m| now.duration_since(m).ok())
            .is_some_and(|age| age > STALE_TEMP_TTL);
        if stale {
            let _ = fs::remove_file(&path);
        }
    }
}

fn read_asset_mime(notes_dir: &Path, asset_id: &str) -> String {
    let mime_path = notes_dir.join("assets").join(format!("{asset_id}.mime"));
    let ext = asset_id.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    fs::read_to_string(&mime_path)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| mime_for_extension(ext).to_owned())
}

fn read_asset_sync(notes_dir: &Path, asset_id: &str) -> Result<ReadAssetOutput, String> {
    let asset_path = notes_dir.join("assets").join(asset_id);
    let meta = match fs::metadata(&asset_path) {
        Ok(m) if m.is_file() => m,
        Ok(_) => return Ok(ReadAssetOutput { asset: None }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ReadAssetOutput { asset: None });
        }
        Err(err) => return Err(format!("notes_read_asset_stat_failed: {err}")),
    };
    if meta.len() > MAX_INLINE_READ_ASSET_BYTES {
        return Err("notes_asset_use_chunked_read".into());
    }
    let bytes = match fs::read(&asset_path) {
        Ok(b) => b,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ReadAssetOutput { asset: None });
        }
        Err(err) => return Err(format!("notes_read_asset_failed: {err}")),
    };
    let mime_type = read_asset_mime(notes_dir, asset_id);
    let byte_length = bytes.len() as u64;
    let data_base64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(ReadAssetOutput {
        asset: Some(NoteAsset {
            id: asset_id.to_owned(),
            uri: format!("note-asset://{asset_id}"),
            mime_type,
            data_base64,
            byte_length,
        }),
    })
}

fn read_asset_chunk_sync(
    notes_dir: &Path,
    asset_id: &str,
    offset: u64,
    length: usize,
) -> Result<ReadAssetChunkOutput, String> {
    let asset_path = notes_dir.join("assets").join(asset_id);
    let mut file = fs::File::open(&asset_path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            format!("notes_asset_not_found: {asset_id}")
        } else {
            format!("notes_read_asset_open_failed: {err}")
        }
    })?;
    let total_bytes = file
        .metadata()
        .map_err(|e| format!("notes_read_asset_stat_failed: {e}"))?
        .len();
    let mime_type = read_asset_mime(notes_dir, asset_id);
    if offset >= total_bytes {
        return Ok(ReadAssetChunkOutput {
            id: asset_id.to_owned(),
            mime_type,
            total_bytes,
            offset,
            data_base64: String::new(),
            eof: true,
        });
    }
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| format!("notes_read_asset_seek_failed: {e}"))?;
    let remaining = (total_bytes - offset).min(length as u64) as usize;
    let mut buf = vec![0u8; remaining];
    file.read_exact(&mut buf)
        .map_err(|e| format!("notes_read_asset_read_failed: {e}"))?;
    let next_offset = offset.saturating_add(buf.len() as u64);
    Ok(ReadAssetChunkOutput {
        id: asset_id.to_owned(),
        mime_type,
        total_bytes,
        offset,
        data_base64: base64::engine::general_purpose::STANDARD.encode(&buf),
        eof: next_offset >= total_bytes,
    })
}

struct ParsedMeta {
    status: String,
    tags: Vec<String>,
    priority: Option<String>,
    title: Option<String>,
}

fn split_frontmatter(raw: &str) -> (Option<&str>, &str) {
    let normalized = raw.strip_prefix('﻿').unwrap_or(raw);
    let Some(rest) = normalized
        .strip_prefix("---\n")
        .or_else(|| normalized.strip_prefix("---\r\n"))
    else {
        return (None, normalized);
    };
    let mut offset = 0usize;
    for line in rest.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed == "---" || trimmed == "..." {
            let fm = &rest[..offset];
            let body = &rest[offset + line.len()..];
            return (Some(fm), body);
        }
        offset += line.len();
    }
    (None, normalized)
}

fn is_quote_token_boundary(bytes: &[u8], idx: usize) -> bool {
    idx == 0
        || matches!(
            bytes[idx - 1],
            b' ' | b'\t' | b',' | b'[' | b']' | b'{' | b'}' | b':'
        )
}

fn strip_yaml_inline_comment(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_single {
            if b == b'\'' {
                if bytes.get(i + 1) == Some(&b'\'') {
                    i += 2;
                    continue;
                }
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        if b == b'\'' && is_quote_token_boundary(bytes, i) {
            in_single = true;
            i += 1;
            continue;
        }
        if b == b'"' && is_quote_token_boundary(bytes, i) {
            in_double = true;
            i += 1;
            continue;
        }
        if b == b'#' && (i == 0 || matches!(bytes[i - 1], b' ' | b'\t')) {
            return raw[..i].trim_end();
        }
        i += 1;
    }
    raw.trim_end()
}

fn flow_tags(lines: &[&str], start: usize, first: &str) -> Option<(Vec<String>, usize)> {
    let mut tags = Vec::new();
    let mut item = String::new();
    let mut quote = None;
    for (i, &raw) in lines.iter().enumerate().skip(start) {
        let line = if i == start {
            &first[1..]
        } else {
            if quote.is_some() {
                if !raw.starts_with([' ', '\t']) || raw.trim().is_empty() {
                    return None;
                }
            } else if !raw.is_empty() && !raw.starts_with([' ', '\t', '#', ']']) {
                return None;
            }
            if !item.is_empty() {
                item.push(' ');
            }
            raw.trim_start()
        };
        let mut chars = line.char_indices().peekable();
        while let Some((j, ch)) = chars.next() {
            if let Some(q) = quote {
                if q == '"' && ch == '\\' {
                    let (_, escaped) = chars.next()?;
                    if !matches!(escaped, 'n' | 'r' | 't' | '"' | '\\' | '/' | ' ' | '\t') {
                        return None;
                    }
                    item.push(ch);
                    item.push(escaped);
                    continue;
                }
                if ch == q {
                    if ch == '\'' && chars.next_if(|&(_, next)| next == '\'').is_some() {
                        item.push_str("''");
                        continue;
                    }
                    quote = None;
                }
            } else if matches!(ch, '[' | '{' | '}') {
                return None;
            } else if matches!(ch, ',' | ']') {
                let (tag, _) = unquote_yaml_scalar(&item);
                if !tag.trim().is_empty() {
                    tags.push(tag.trim().to_owned());
                }
                item.clear();
                if ch == ']' {
                    let tail = line[j + 1..].trim_start();
                    return (tail.is_empty() || tail.starts_with('#')).then_some((tags, i));
                }
                continue;
            } else if ch == '#' && ((i != start && j == 0) || line[..j].ends_with([' ', '\t'])) {
                break;
            } else if item.is_empty() {
                if matches!(ch, ' ' | '\t') {
                    continue;
                }
                if matches!(ch, '"' | '\'') {
                    quote = Some(ch);
                }
            }
            item.push(ch);
        }
        item.truncate(item.trim_end().len());
    }
    None
}

fn find_closing_quote_byte(raw: &str, quote: u8, start: usize) -> Option<usize> {
    let bytes = raw.as_bytes();
    let mut i = start;
    while i < bytes.len() {
        let b = bytes[i];
        if quote == b'"' {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == b'"' {
                return Some(i);
            }
        } else if b == b'\'' {
            if bytes.get(i + 1) == Some(&b'\'') {
                i += 2;
                continue;
            }
            return Some(i);
        }
        i += 1;
    }
    None
}

fn unquote_yaml_scalar(raw: &str) -> (String, bool) {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        let inner = &trimmed[1..trimmed.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\'
                && let Some(next) = chars.next()
            {
                match next {
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    other => out.push(other),
                }
            } else {
                out.push(ch);
            }
        }
        return (out, true);
    }
    if trimmed.len() >= 2 && trimmed.starts_with('\'') && trimmed.ends_with('\'') {
        let inner = &trimmed[1..trimmed.len() - 1];
        return (inner.replace("''", "'"), true);
    }
    (trimmed.to_owned(), false)
}

fn is_yaml_block_header(value: &str) -> bool {
    let mut chars = value.chars();
    let Some(style) = chars.next() else {
        return false;
    };
    if style != '|' && style != '>' {
        return false;
    }
    let rest: String = chars.collect();
    matches!(
        rest.as_bytes(),
        [] | [b'+' | b'-']
            | [b'1'..=b'9']
            | [b'+' | b'-', b'1'..=b'9']
            | [b'1'..=b'9', b'+' | b'-']
    )
}

pub(crate) fn normalize_frontmatter_status(raw: &str, was_quoted: bool) -> String {
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return String::new();
    }
    let lower = collapsed.to_lowercase();
    if !was_quoted && matches!(lower.as_str(), "null" | "~") {
        return String::new();
    }
    match lower.as_str() {
        "idea" | "ideas" => "idea".into(),
        "draft" => "draft".into(),
        "todo" | "to-do" | "to do" | "to_do" => "todo".into(),
        "active" => "active".into(),
        "in-progress" | "in_progress" | "in progress" | "doing" => "in-progress".into(),
        "done" | "completed" | "complete" => "done".into(),
        "archive" | "archived" => "archived".into(),
        _ => lower,
    }
}

fn unquote_frontmatter_key(key: &str) -> &str {
    ['\'', '"']
        .into_iter()
        .find_map(|quote| key.strip_prefix(quote)?.strip_suffix(quote))
        .unwrap_or(key)
}

fn parse_frontmatter(raw: &str) -> ParsedMeta {
    let (fm, _) = split_frontmatter(raw);
    let mut status = String::new();
    let mut tags = Vec::new();
    let mut priority = None;
    let mut title = None;

    if let Some(fm) = fm {
        let lines: Vec<&str> = fm.lines().collect();
        let mut in_tags = false;
        let mut i = 0usize;
        while i < lines.len() {
            let line = lines[i];
            let trimmed = line.trim();
            if in_tags {
                if let Some(item) = trimmed.strip_prefix("- ") {
                    let (clean, _) = unquote_yaml_scalar(strip_yaml_inline_comment(item));
                    if !clean.trim().is_empty() {
                        tags.push(clean.trim().to_owned());
                    }
                    i += 1;
                    continue;
                } else if !trimmed.is_empty() && !trimmed.starts_with('#') {
                    in_tags = false;
                }
            }
            // Skip comments, blank lines, and indented nested mapping entries.
            if trimmed.is_empty() || trimmed.starts_with('#') || line.starts_with([' ', '\t']) {
                i += 1;
                continue;
            }
            if let Some((key, val)) = line.split_once(':') {
                let k = unquote_frontmatter_key(key.trim()).to_ascii_lowercase();
                let v = strip_yaml_inline_comment(val.trim());
                match k.as_str() {
                    "title" => {
                        let (clean, was_quoted) = unquote_yaml_scalar(v);
                        let clean = clean.trim();
                        if !clean.is_empty()
                            && (was_quoted
                                || !matches!(clean.to_ascii_lowercase().as_str(), "null" | "~"))
                        {
                            title = Some(clean.to_owned());
                        }
                    }
                    "status" => {
                        let raw_val = val.trim();
                        let first_byte = raw_val.as_bytes().first().copied();
                        if matches!(first_byte, Some(b'"' | b'\'')) {
                            let quote = first_byte.unwrap();
                            if let Some(close) = find_closing_quote_byte(raw_val, quote, 1) {
                                let (clean, _) = unquote_yaml_scalar(&raw_val[..=close]);
                                status = normalize_frontmatter_status(&clean, true);
                            } else {
                                // Multiline quoted scalar: scan only indented/blank continuation lines.
                                let mut combined = raw_val.to_owned();
                                let mut closed_at = None;
                                for (j, next) in lines.iter().enumerate().skip(i + 1) {
                                    if !next.trim().is_empty() && !next.starts_with([' ', '\t']) {
                                        break;
                                    }
                                    if let Some(close) = find_closing_quote_byte(next, quote, 0) {
                                        combined.push(' ');
                                        combined.push_str(next[..=close].trim_start());
                                        closed_at = Some(j);
                                        break;
                                    }
                                    combined.push(' ');
                                    combined.push_str(next.trim());
                                }
                                if let Some(end_idx) = closed_at {
                                    let (clean, _) = unquote_yaml_scalar(&combined);
                                    status = normalize_frontmatter_status(&clean, true);
                                    i = end_idx + 1;
                                    continue;
                                } else {
                                    // Malformed unclosed quote: stay on this line only.
                                    status = normalize_frontmatter_status(&raw_val[1..], true);
                                }
                            }
                        } else if is_yaml_block_header(v) {
                            let mut parts = Vec::new();
                            let mut j = i + 1;
                            while j < lines.len() {
                                let next = lines[j];
                                if next.starts_with([' ', '\t']) {
                                    let piece = next.trim();
                                    if !piece.is_empty() {
                                        parts.push(piece);
                                    }
                                    j += 1;
                                } else if next.trim().is_empty() {
                                    let mut look = j + 1;
                                    while look < lines.len() && lines[look].trim().is_empty() {
                                        look += 1;
                                    }
                                    if look < lines.len() && lines[look].starts_with([' ', '\t']) {
                                        j += 1;
                                    } else {
                                        break;
                                    }
                                } else {
                                    break;
                                }
                            }
                            status = normalize_frontmatter_status(&parts.join(" "), true);
                            i = j;
                            continue;
                        } else if v.is_empty() {
                            let mut probe = i + 1;
                            while probe < lines.len() {
                                let t = lines[probe].trim();
                                if t.is_empty()
                                    || (lines[probe].starts_with([' ', '\t']) && t.starts_with('#'))
                                {
                                    probe += 1;
                                } else {
                                    break;
                                }
                            }
                            if probe < lines.len()
                                && lines[probe].starts_with([' ', '\t'])
                                && !lines[probe].trim().starts_with('#')
                            {
                                let (clean, was_quoted) = unquote_yaml_scalar(
                                    strip_yaml_inline_comment(lines[probe].trim()),
                                );
                                status = normalize_frontmatter_status(&clean, was_quoted);
                                i = probe + 1;
                                continue;
                            } else {
                                status.clear();
                            }
                        } else {
                            // Plain scalar (may fold across indented non-comment continuation lines when no inline comment).
                            let had_inline_comment = v.len() < raw_val.len();
                            let mut parts = vec![v];
                            let mut end_idx = i;
                            if !had_inline_comment {
                                let mut j = i + 1;
                                while j < lines.len() {
                                    let next = lines[j];
                                    let trimmed_next = next.trim();
                                    if next.starts_with([' ', '\t'])
                                        && !trimmed_next.is_empty()
                                        && !trimmed_next.starts_with('#')
                                    {
                                        parts.push(trimmed_next);
                                        end_idx = j;
                                        j += 1;
                                    } else if trimmed_next.is_empty() {
                                        let mut look = j + 1;
                                        while look < lines.len() && lines[look].trim().is_empty() {
                                            look += 1;
                                        }
                                        if look < lines.len()
                                            && lines[look].starts_with([' ', '\t'])
                                            && !lines[look].trim().starts_with('#')
                                        {
                                            j += 1;
                                        } else {
                                            break;
                                        }
                                    } else {
                                        break;
                                    }
                                }
                            }
                            status = normalize_frontmatter_status(&parts.join(" "), false);
                            if end_idx > i {
                                i = end_idx + 1;
                                continue;
                            }
                        }
                    }
                    "priority" => {
                        let (clean, was_quoted) = unquote_yaml_scalar(v);
                        let clean = clean.trim();
                        if !clean.is_empty()
                            && (was_quoted
                                || !matches!(clean.to_ascii_lowercase().as_str(), "null" | "~"))
                        {
                            priority = Some(clean.to_owned());
                        } else {
                            priority = None;
                        }
                    }
                    "tags" => {
                        let mut v = if v.starts_with('[') { val.trim() } else { v };
                        if v.is_empty() {
                            while let Some(next) = lines.get(i + 1) {
                                let trimmed = next.trim();
                                if trimmed.is_empty() || trimmed.starts_with('#') {
                                    i += 1;
                                    continue;
                                }
                                if next.starts_with([' ', '\t']) && trimmed.starts_with('[') {
                                    i += 1;
                                    v = trimmed;
                                }
                                break;
                            }
                        }
                        if v.is_empty() {
                            in_tags = true;
                        } else if v.starts_with('[') {
                            if let Some((items, end)) = flow_tags(&lines, i, v) {
                                tags.extend(items);
                                i = end;
                            }
                        } else {
                            let (clean, was_quoted) = unquote_yaml_scalar(v);
                            let clean = clean.trim();
                            if !clean.is_empty()
                                && (was_quoted
                                    || !matches!(clean.to_ascii_lowercase().as_str(), "null" | "~"))
                            {
                                tags.push(clean.to_owned());
                            }
                        }
                    }
                    _ => {}
                }
            }
            i += 1;
        }
    }

    ParsedMeta {
        status,
        tags,
        priority,
        title,
    }
}

fn title_span<'a>(raw: &'a str, mut lines: impl Iterator<Item = &'a str>) -> (usize, String) {
    let (head, suffix) = raw.split_at(strip_yaml_inline_comment(raw).len());
    let value = head.trim_start();
    if value.is_empty() {
        let mut prefix = suffix.to_owned();
        for line in lines.by_ref() {
            let trimmed = line.trim_start();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                prefix.push_str(line);
                continue;
            }
            if !line.starts_with([' ', '\t']) {
                break;
            }
            let (extra, tail) = title_span(line, lines);
            let end = prefix.len() - suffix.len() + line.len() + extra;
            if !prefix.contains('#') {
                return (end, tail);
            }
            if tail.contains('#') {
                prefix.push_str(&tail);
            }
            return (end, prefix);
        }
        return (0, suffix.to_owned());
    }
    let quote = value.bytes().next().filter(|b| matches!(b, b'\'' | b'"'));
    if quote.is_some_and(|q| find_closing_quote_byte(value, q, 1).is_some()) {
        return (0, suffix.to_owned());
    }
    let block = is_yaml_block_header(value);
    let mut indent = None;
    let mut scanned = 0;
    let mut end = 0;
    for line in lines {
        scanned += line.len();
        if line.trim().is_empty() {
            continue;
        }
        if !line.starts_with([' ', '\t']) {
            break;
        }
        if let Some(q) = quote {
            if let Some(close) = find_closing_quote_byte(line, q, 0) {
                return (scanned, line[close + 1..].to_owned());
            }
            continue;
        }
        if block {
            let spaces = line.len() - line.trim_start_matches(' ').len();
            let required = indent.get_or_insert_with(|| {
                value
                    .bytes()
                    .find(u8::is_ascii_digit)
                    .map_or(spaces, |d| usize::from(d - b'0'))
            });
            if spaces < *required {
                break;
            }
        } else {
            let plain = strip_yaml_inline_comment(line);
            if plain.is_empty() {
                break;
            }
            let tail = &line[plain.len()..];
            if tail.contains('#') {
                return (scanned, tail.to_owned());
            }
        }
        end = scanned;
    }
    (end, suffix.to_owned())
}

fn retitle(raw: &str, title: &str) -> Result<String, String> {
    let title = title.trim();
    if title.is_empty() || title.contains(['\n', '\r', '\0']) {
        return Err("notes_invalid_title".into());
    }
    let (fm, body) = split_frontmatter(raw);
    let eol = if raw.contains("\r\n") { "\r\n" } else { "\n" };
    let mut next = raw.to_owned();
    let mut replaced = false;
    if let Some(fm) = fm {
        let mut start = raw.find('\n').unwrap() + 1;
        let mut lines = fm.split_inclusive('\n');
        while let Some(line) = lines.next() {
            if let Some((key, raw_value)) = line.split_once(':')
                && unquote_frontmatter_key(key.trim_end()).eq_ignore_ascii_case("title")
            {
                let (extra, suffix) = title_span(raw_value, lines);
                let end = start + line.len() + extra;
                let value = title.replace('\'', "''");
                next.replace_range(start..end, &format!("{key}: '{value}'{suffix}"));
                replaced = true;
                break;
            }
            start += line.len();
        }
    }
    if !replaced {
        let offset = raw.len() - body.len();
        let first = body.trim_start();
        let start = raw.len() - first.len();
        let indent = raw[offset..start].rsplit('\n').next().unwrap();
        if indent.len() <= 3
            && indent.bytes().all(|b| b == b' ')
            && (first.starts_with("# ") || first.starts_with("#\t"))
        {
            next.replace_range(
                start..start + first.lines().next().unwrap().len(),
                &format!("# {title}"),
            );
        } else {
            let gap = if fm.is_some() && !raw[..offset].ends_with('\n') {
                eol
            } else {
                ""
            };
            next.insert_str(offset, &format!("{gap}# {title}{eol}{eol}"));
        }
    }
    if next.len() > MAX_NOTE_BYTES {
        return Err("notes_content_too_large".into());
    }
    Ok(next)
}

fn extract_title(raw: &str, fallback: &str) -> String {
    let parsed = parse_frontmatter(raw);
    if let Some(t) = parsed.title {
        return t;
    }
    let (_, body) = split_frontmatter(raw);
    let mut in_fence = false;
    let mut first_plain: Option<String> = None;
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('#') {
            let heading = rest.trim_start_matches('#').trim();
            if !heading.is_empty() {
                return heading.chars().take(80).collect();
            }
        }
        if first_plain.is_none() {
            first_plain = Some(trimmed.chars().take(80).collect());
        }
    }
    first_plain.unwrap_or_else(|| fallback.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn test_store() -> (TempDirGuard, NotesStore) {
        let dir =
            std::env::temp_dir().join(format!("maka-notes-test-{}", uuid::Uuid::now_v7().simple()));
        fs::create_dir_all(&dir).unwrap();
        let (events, _) = broadcast::channel(16);
        let store = NotesStore {
            root_id: "test-root".to_owned(),
            notes_dir: dir.clone(),
            write_lock: Mutex::new(()),
            summary_cache: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
            link_index_cache: links::new_link_index_cache(),
            active_uploads: std::sync::Mutex::new(BTreeMap::new()),
            events,
            stopping: CancellationToken::new(),
        };
        (TempDirGuard(dir), store)
    }

    #[tokio::test]
    async fn list_distinguishes_markdown_directories_and_refreshes_changed_notes() {
        let (_guard, store) = test_store();
        let folder = store.notes_dir.join("archive.md");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("ignored.txt"), "# Not a note").unwrap();
        let path = folder.join("entry.md");
        for title in ["First", "Longer title"] {
            fs::write(&path, format!("# {title}")).unwrap();
            let list = store.list(ListInput::default()).await.unwrap();
            assert_eq!(list.folders, ["archive.md"]);
            assert_eq!(list.notes.len(), 1);
            assert_eq!(list.notes[0].id, "archive.md/entry");
            assert_eq!(list.notes[0].title, title);
        }
    }

    #[tokio::test]
    async fn unified_write_covers_create_empty_overwrite_patch_move_and_guards() {
        let (_guard, store) = test_store();

        let created = store
            .write(WriteInput {
                id: Some("drafts/empty".into()),
                content: Some(String::new()),
                ..Default::default()
            })
            .await
            .unwrap();
        let rev0 = match created {
            WriteOutput::Created { note } => {
                assert_eq!(note.id, "drafts/empty");
                assert_eq!(note.content, "");
                note.revision
            }
            other => panic!("expected Created, got {other:?}"),
        };

        let updated = store
            .write(WriteInput {
                id: Some("drafts/empty".into()),
                content: Some("# Spec\nalpha beta alpha\n".into()),
                expected_revision: Some(rev0.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        let rev1 = match updated {
            WriteOutput::Updated { note } => {
                assert_eq!(note.title, "Spec");
                note.revision
            }
            other => panic!("expected Updated, got {other:?}"),
        };

        let conflict = store
            .write(WriteInput {
                id: Some("drafts/empty".into()),
                content: Some("stale".into()),
                expected_revision: Some(rev0),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(matches!(conflict, WriteOutput::Conflict { .. }));

        let missing = store
            .write(WriteInput {
                id: Some("does/not/exist".into()),
                content: Some("nope".into()),
                expected_revision: Some(rev1.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(matches!(missing, WriteOutput::NotFound));

        let patched = store
            .write(WriteInput {
                action: WriteAction::Patch,
                id: Some("drafts/empty".into()),
                old_string: Some("alpha".into()),
                new_string: Some("gamma".into()),
                replace_all: true,
                expected_revision: Some(rev1),
                ..Default::default()
            })
            .await
            .unwrap();
        match patched {
            WriteOutput::Patched { note } => {
                assert_eq!(note.content, "# Spec\ngamma beta gamma\n");
            }
            other => panic!("expected Patched, got {other:?}"),
        }

        let moved = store
            .write(WriteInput {
                action: WriteAction::Move,
                id: Some("drafts/empty".into()),
                target_id: Some("specs/final".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        match moved {
            WriteOutput::Moved { note } => {
                assert_eq!(note.id, "specs/final");
                assert_eq!(note.uri, "note://specs/final");
            }
            other => panic!("expected Moved, got {other:?}"),
        }

        let err = store
            .write(WriteInput {
                action: WriteAction::Write,
                id: Some("specs/final".into()),
                old_string: Some("gamma".into()),
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert!(err.contains("notes_write_unexpected_fields"));
    }

    #[tokio::test]
    async fn recursive_delete_is_scoped_and_publishes_the_removed_subtree() {
        let (_guard, store) = test_store();
        for id in ["a/b/c", "a/d", "ab/e"] {
            write_note_sync(&store.notes_dir, id, "# note").unwrap();
        }
        let hidden = store.notes_dir.join("a/.hidden");
        fs::create_dir(&hidden).unwrap();
        fs::write(hidden.join("meta.md"), "# metadata").unwrap();
        fs::write(store.notes_dir.join("a/._foo.md"), "metadata").unwrap();
        let mut events = store.events.subscribe();
        assert_eq!(
            store
                .list(ListInput { query: None })
                .await
                .unwrap()
                .notes
                .len(),
            3
        );
        let input = serde_json::from_str(r#"{"path":"a"}"#).unwrap();
        assert!(
            store
                .delete_folder(input)
                .await
                .unwrap_err()
                .contains("notes_folder_not_empty")
        );
        let delete = |path: &str| {
            store.delete_folder(DeleteFolderInput {
                path: path.into(),
                recursive: true,
            })
        };
        for path in ["", "/", "..", "a/../ab", "/a", "assets", "ASSETS/sub"] {
            assert!(delete(path).await.is_err());
        }
        #[cfg(unix)]
        {
            let link = store.notes_dir.join("a/link");
            std::os::unix::fs::symlink(&store.notes_dir, &link).unwrap();
            for path in ["a/link/ab", "a/link", "a"] {
                assert!(delete(path).await.is_err());
            }
            let hidden_link = hidden.join("link");
            fs::rename(link, &hidden_link).unwrap();
            assert!(delete("a").await.is_err());
            fs::remove_file(hidden_link).unwrap();
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::ffi::OsStrExt;
            let opaque = store
                .notes_dir
                .join("a")
                .join(std::ffi::OsStr::from_bytes(b"\xff"));
            fs::create_dir(&opaque).unwrap();
            fs::write(opaque.join("other.md"), "# opaque").unwrap();
        }
        assert!(delete("a").await.unwrap().deleted);
        assert!(!delete("a").await.unwrap().deleted);
        assert!(!store.notes_dir.join("a").exists());
        assert!(store.notes_dir.join("ab/e.md").is_file());
        assert_eq!(
            store
                .summary_cache
                .lock()
                .unwrap()
                .keys()
                .collect::<Vec<_>>(),
            ["ab/e"]
        );
        let WatchEvent::FolderDeleted {
            path,
            mut deleted_ids,
        } = events.try_recv().unwrap()
        else {
            panic!("expected subtree deletion");
        };
        deleted_ids.sort();
        assert_eq!(path, "a");
        assert_eq!(deleted_ids, ["a/b/c", "a/d"]);
        fs::create_dir(store.notes_dir.join("empty")).unwrap();
        let empty = serde_json::from_str(r#"{"path":"empty"}"#).unwrap();
        assert!(store.delete_folder(empty).await.unwrap().deleted);
        assert!(!store.notes_dir.join("empty").exists());
    }

    #[tokio::test]
    async fn rename_keeps_body_and_metadata_and_never_overwrites_another_note() {
        let (_guard, store) = test_store();
        let original = "\u{feff}---\r\ntags: [one]\r\ntitle: old # keep\r\n---\r\n# Body\r\n";
        write_note_sync(&store.notes_dir, "a/id", original).unwrap();
        write_note_sync(&store.notes_dir, "a/taken", "# Taken").unwrap();
        let rename = |target: &str| {
            store.move_note(MoveInput {
                id: "a/id".into(),
                target_id: target.into(),
                title: Some("It's: new #1".into()),
            })
        };
        assert!(
            rename("a/taken")
                .await
                .unwrap_err()
                .contains("notes_already_exists")
        );
        assert_eq!(
            fs::read_to_string(store.notes_dir.join("a/id.md")).unwrap(),
            original
        );
        assert_eq!(
            fs::read_to_string(store.notes_dir.join("a/taken.md")).unwrap(),
            "# Taken"
        );
        let doc = rename("a/new").await.unwrap().note;
        assert_eq!(doc.title, "It's: new #1");
        assert_eq!(
            fs::read_to_string(store.notes_dir.join("a/new.md")).unwrap(),
            "\u{feff}---\r\ntags: [one]\r\ntitle: 'It''s: new #1' # keep\r\n---\r\n# Body\r\n"
        );
        assert!(!store.notes_dir.join("a/id.md").exists());
        assert_eq!(retitle("\n# Old\nText", "New").unwrap(), "\n# New\nText");
        assert_eq!(
            retitle("---\ntags: []\n---\nText", "New").unwrap(),
            "---\ntags: []\n---\n# New\n\nText"
        );
    }

    #[tokio::test]
    async fn rename_updates_quoted_title_keys_without_changing_the_body_heading() {
        for key in ["\"title\"", "'Title'"] {
            let (_guard, store) = test_store();
            let prefix = format!("---\r\nmeta:\r\n  'title': Nested\r\n{key}: ");
            let tail = " # keep\r\n---\r\n# Chapter one\r\nDetails.\r\n";
            let original =
                write_note_sync(&store.notes_dir, "a", &format!("{prefix}Old{tail}")).unwrap();
            let moved = store
                .move_note(MoveInput {
                    id: "a".into(),
                    target_id: "b".into(),
                    title: Some("New".into()),
                })
                .await
                .unwrap();
            assert_eq!(
                fs::read_to_string(store.notes_dir.join("b.md")).unwrap(),
                format!("{prefix}'New'{tail}")
            );
            assert_eq!(original.title, "Old");
            assert_eq!(moved.note.title, "New");
        }
    }

    #[test]
    fn retitle_replaces_the_complete_multiline_title() {
        for old in [
            "|- # keep\n  Original\n\n  Subtitle",
            ">- # keep\n  Original\n  # Example\n  Subtitle",
            "|2- # keep\n    Original\n  # Example\n  Subtitle",
            "\"Original\n\n  # Example\n  Subtitle\" # keep",
            "'It''s\n  # Example\n  Subtitle' # keep",
            "Original\n\n  Subtitle # keep",
        ] {
            let tail = "\n\n # separate\nauthor: Alex\n---\n# Chapter\nKeep.\n";
            assert_eq!(
                retitle(&format!("---\ntitle: {old}{tail}"), "New").unwrap(),
                format!("---\ntitle: 'New' # keep{tail}")
            );
        }
    }

    #[test]
    fn retitle_classifies_the_first_indented_value() {
        for (value, suffix) in [
            ("\n  |- # keep\n    Original\n    Subtitle", " # keep"),
            ("\n  \"Original\n  # Example\n  Subtitle\"", ""),
            ("\n  \"Original\n  Part #2\" # keep", " # keep"),
            ("\n  # note title\n  Original", "\n  # note title"),
            (" # keep\n  'Original\n  Part #2'", " # keep"),
            (" # label\n  |- # keep\n    Old", " # label\n # keep"),
            (" # label", " # label"),
            ("\n  # comment only", "\n  # comment only"),
        ] {
            let tail = "\n\n # separate\nauthor: Alex\n---\n# Chapter\n";
            assert_eq!(
                retitle(&format!("---\ntitle:{value}{tail}"), "New").unwrap(),
                format!("---\ntitle: 'New'{suffix}{tail}")
            );
        }
    }

    #[test]
    fn retitle_preserves_leading_indented_code() {
        let prefix = "---\r\ntags: [one]\r\n---\r\n";
        for indent in ["    ", "\t", "  \t"] {
            let body = format!("{indent}# sample\r\n{indent}echo OK\r\n\r\n# Real\r\n");
            assert_eq!(
                retitle(&format!("{prefix}{body}"), "New").unwrap(),
                format!("{prefix}# New\r\n\r\n{body}")
            );
        }
        assert_eq!(
            retitle("\n   #\tOld\nText", "New").unwrap(),
            "\n   # New\nText"
        );
    }

    #[tokio::test]
    async fn move_folder_is_atomic_and_rejects_collisions() {
        let (_guard, store) = test_store();

        store
            .create(CreateInput {
                id: Some("a/specs/one".into()),
                title: Some("One".into()),
                content: Some(
                    "# One
"
                    .into(),
                ),
            })
            .await
            .unwrap();
        store
            .create(CreateInput {
                id: Some("a/specs/two".into()),
                title: Some("Two".into()),
                content: Some(
                    "# Two
"
                    .into(),
                ),
            })
            .await
            .unwrap();
        store
            .create(CreateInput {
                id: Some("b/specs/two".into()),
                title: Some("Existing".into()),
                content: Some(
                    "# Existing
"
                    .into(),
                ),
            })
            .await
            .unwrap();

        // Collision rejects upfront without moving a/specs/one.
        let err = store
            .move_folder(MoveFolderInput {
                path: "a/specs".into(),
                target_path: "b/specs".into(),
            })
            .await
            .unwrap_err();
        assert!(err.contains("notes_folder_already_exists"), "got {err}");
        let read_id = |id: &str| ReadInput {
            id: id.into(),
            ..Default::default()
        };
        assert!(
            store
                .read(read_id("a/specs/one"))
                .await
                .unwrap()
                .note
                .is_some()
        );
        assert!(
            store
                .read(read_id("a/specs/two"))
                .await
                .unwrap()
                .note
                .is_some()
        );

        // Self/descendant move rejected.
        let desc_err = store
            .move_folder(MoveFolderInput {
                path: "a/specs".into(),
                target_path: "a/specs/nested".into(),
            })
            .await
            .unwrap_err();
        assert!(
            desc_err.contains("notes_move_folder_invalid"),
            "got {desc_err}"
        );

        // Valid move relocates entire folder atomically and emits one FolderMoved event.
        let mut rx = store.events.subscribe();
        let moved = store
            .move_folder(MoveFolderInput {
                path: "a/specs".into(),
                target_path: "archive/specs".into(),
            })
            .await
            .unwrap();
        assert_eq!(moved.path, "archive/specs");
        assert_eq!(moved.moved_notes.len(), 2);
        assert!(
            store
                .read(read_id("a/specs/one"))
                .await
                .unwrap()
                .note
                .is_none()
        );
        assert!(
            store
                .read(read_id("archive/specs/one"))
                .await
                .unwrap()
                .note
                .is_some()
        );
        assert!(
            store
                .read(read_id("archive/specs/two"))
                .await
                .unwrap()
                .note
                .is_some()
        );
        match rx.try_recv().unwrap() {
            WatchEvent::FolderMoved {
                from_path,
                to_path,
                moved_notes,
            } => {
                assert_eq!(from_path, "a/specs");
                assert_eq!(to_path, "archive/specs");
                assert_eq!(moved_notes.len(), 2);
            }
            other => panic!("expected FolderMoved event, got {other:?}"),
        }
        assert!(
            rx.try_recv().is_err(),
            "folder move must emit a single event"
        );

        // Moving an empty folder still emits one FolderMoved event so peer windows refresh.
        store
            .create_folder(CreateFolderInput {
                path: "empty_src".into(),
            })
            .await
            .unwrap();
        let empty_moved = store
            .move_folder(MoveFolderInput {
                path: "empty_src".into(),
                target_path: "archive/empty_dst".into(),
            })
            .await
            .unwrap();
        assert_eq!(empty_moved.path, "archive/empty_dst");
        assert!(empty_moved.moved_notes.is_empty());
        match rx.try_recv().unwrap() {
            WatchEvent::FolderMoved {
                from_path,
                to_path,
                moved_notes,
            } => {
                assert_eq!(from_path, "empty_src");
                assert_eq!(to_path, "archive/empty_dst");
                assert!(moved_notes.is_empty());
            }
            other => panic!("expected FolderMoved for empty folder, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn move_folder_keeps_hidden_metadata_out_of_the_note_list() {
        for hidden in ["._one.md", ".hidden/meta.md", ".DS_Store"] {
            let (_guard, store) = test_store();
            let note = write_note_sync(&store.notes_dir, "a/one", "# One").unwrap();
            let metadata = store.notes_dir.join("a").join(hidden);
            fs::create_dir_all(metadata.parent().unwrap()).unwrap();
            fs::write(metadata, [0xff]).unwrap();

            let result = store
                .move_folder(MoveFolderInput {
                    path: "a".into(),
                    target_path: "b".into(),
                })
                .await;
            assert_eq!(
                result.map(|out| out.moved_notes),
                Ok(vec![MovedNoteRef {
                    from_id: note.id,
                    to_id: "b/one".into(),
                    revision: note.revision,
                }])
            );
            let list = store.list(ListInput::default()).await.unwrap();
            assert_eq!(list.notes.len(), 1);
            assert_eq!(list.notes[0].id, "b/one");
            let moved = store.notes_dir.join("b").join(hidden);
            assert_eq!(fs::read(moved).unwrap(), [0xff]);
        }
    }

    #[test]
    fn file_url_round_trips_literal_paths_via_url_crate() {
        let dir = std::env::temp_dir().join(format!(
            "maka-notes-url-test-{}",
            uuid::Uuid::now_v7().simple()
        ));
        #[cfg(unix)]
        let sample = dir.join(r"team\archive").join("clip #1.mp4");
        #[cfg(windows)]
        let sample = dir.join("team archive").join("clip #1.mp4");

        let url = file_url_for_path(&sample).expect("valid file URL");
        assert!(url.starts_with("file:///"), "got {url}");
        let round_trip = decode_import_source_path(&url).expect("decode file URL");
        assert_eq!(round_trip, sample);

        #[cfg(windows)]
        {
            let verbatim = PathBuf::from(format!(r"\\?\{}", sample.display()));
            assert_eq!(file_url_for_path(&verbatim).as_deref(), Some(url.as_str()));
        }
    }

    #[test]
    fn parse_frontmatter_reads_multiline_flow_tags() {
        let parsed = parse_frontmatter(
            "---\ntags: [alpha, # ]\n  'a, b',\n  \"x # ]\"] # tags\npriority: high\n---\nBody",
        );
        assert_eq!(parsed.tags, ["alpha", "a, b", "x # ]"]);
        assert_eq!(parsed.priority.as_deref(), Some("high"));
        let nested = parse_frontmatter("---\ntags:\n  [\"a]\n  #b\",\n  beta\n]\n---\nBody");
        assert_eq!(nested.tags, ["a] #b", "beta"]);
        let broken = parse_frontmatter("---\ntags: [alpha,\npriority: high\n---\nBody");
        assert!(broken.tags.is_empty());
        assert_eq!(broken.priority.as_deref(), Some("high"));
    }

    #[test]
    fn parse_frontmatter_distinguishes_leading_hash_tags_from_comments() {
        let hash = parse_frontmatter("---\ntags: [#todo, work]\n---\nBody");
        assert_eq!(hash.tags, ["#todo", "work"]);
        let comment = parse_frontmatter("---\ntags: [ # keep\n  alpha]\n---\nBody");
        assert_eq!(comment.tags, ["alpha"]);
        let escaped = parse_frontmatter("---\ntags: [\"a\\\\b\", \"x\\\"y\"]\n---\nBody");
        assert_eq!(escaped.tags, ["a\\b", "x\"y"]);
    }

    #[test]
    fn parse_frontmatter_respects_flow_tag_boundaries() {
        let plain = parse_frontmatter("---\ntags: [alpha, the '90s]\n---\nBody");
        assert_eq!(plain.tags, ["alpha", "the '90s"]);
        let more = parse_frontmatter("---\ntags: [alpha,\n  Class of '24, beta] # keep\n---\nBody");
        assert_eq!(more.tags, ["alpha", "Class of '24", "beta"]);
        for list in [
            "[alpha,\n  [beta, delta]\n]",
            "[alpha, [beta]",
            "[\"alpha\n# [done\"]",
            "[\"alpha\n] done\"]",
            "[\"proj\\\n  ect\", proj ect]",
            "[\"\\u4e2d\\u6587\",\n  beta]",
            "[broken,",
        ] {
            let raw =
                format!("---\ntags: [alpha,\n  beta]\nTags: {list}\npriority: high\n---\nBody");
            let parsed = parse_frontmatter(&raw);
            assert_eq!(parsed.tags, ["alpha", "beta"], "{list}");
            assert_eq!(parsed.priority.as_deref(), Some("high"));
        }
    }

    #[test]
    fn parse_frontmatter_reads_quoted_property_keys() {
        let parsed = parse_frontmatter(
            "---\n'Title': Spec\n\"status\": todo # keep\n'priority': low\n\"Tags\": [ux]\nmeta:\n  \"title\": nested\n  \"status\": nested\n---\n",
        );
        assert_eq!(parsed.title.as_deref(), Some("Spec"));
        assert_eq!(parsed.status, "todo");
        assert_eq!(parsed.priority.as_deref(), Some("low"));
        assert_eq!(parsed.tags, ["ux"]);
    }

    #[test]
    fn parse_frontmatter_exposes_explicit_statuses_handles_dots_delimiter_and_ignores_nested_keys()
    {
        // Plain note without frontmatter returns empty status (not implicit "todo").
        let plain = parse_frontmatter("# Plain Heading\n\nBody text");
        assert_eq!(plain.status, "");
        assert_eq!(plain.priority, None);
        assert!(plain.tags.is_empty());

        // YAML `...` closing delimiter stops before body `---` horizontal rule.
        let with_dots = "---\ntitle: Roadmap\nstatus: idea # spark\npriority: P0\ntags: [ux, pool]\n...\n\n# Body\n\n---\n\nAfter HR\n";
        let (fm, body) = split_frontmatter(with_dots);
        assert!(fm.is_some());
        assert_eq!(body, "\n# Body\n\n---\n\nAfter HR\n");
        let parsed = parse_frontmatter(with_dots);
        assert_eq!(parsed.title.as_deref(), Some("Roadmap"));
        assert_eq!(parsed.status, "idea");
        assert_eq!(parsed.priority.as_deref(), Some("P0"));
        assert_eq!(parsed.tags, vec!["ux", "pool"]);

        // Workflow statuses and custom values stay distinct; null/~ map to empty; nested keys ignored.
        for (raw, expected) in [
            ("---\nstatus: draft\n---\n", "draft"),
            ("---\nstatus: todo\n---\n", "todo"),
            ("---\nstatus: active\n---\n", "active"),
            ("---\nstatus: In Progress\n---\n", "in-progress"),
            ("---\nstatus: completed\n---\n", "done"),
            ("---\nstatus: archived\n---\n", "archived"),
            ("---\nstatus: needs-review\n---\n", "needs-review"),
            ("---\nstatus: |2-\n  idea\n---\n", "idea"),
            ("---\nstatus: null\n---\n", ""),
            ("---\nstatus: ~\n---\n", ""),
            ("---\nstatus: \"null\"\n---\n", "null"),
            ("---\nmeta:\n  status: nested-only\n---\n", ""),
            ("---\nstatus: draft\nstatus: active\n---\n", "active"),
            ("---\nstatus: \"in\n  progress\"\n---\n", "in-progress"),
            ("---\nstatus: in\n  progress\n---\n", "in-progress"),
        ] {
            assert_eq!(parse_frontmatter(raw).status, expected, "raw={raw:?}");
        }

        let block_tags = parse_frontmatter(
            "---\ntags:\n  # first\n  - ux\n  # keep\n  - pool\npriority: high\n---\n",
        );
        assert_eq!(block_tags.tags, ["ux", "pool"]);
        assert_eq!(block_tags.priority.as_deref(), Some("high"));

        // Quoted flow-list tags with " # " and "," parse losslessly; unquoted null/~ tags stay empty.
        let quoted_tags = parse_frontmatter(
            "---\ntags: [ux, \"x # y\", \"a,b\", 中文] # trailing comment\n---\n# Body",
        );
        assert_eq!(quoted_tags.tags, vec!["ux", "x # y", "a,b", "中文"]);
        assert!(parse_frontmatter("---\ntags: null\n---\n").tags.is_empty());
        assert!(parse_frontmatter("---\ntags: ~\n---\n").tags.is_empty());
        assert_eq!(
            parse_frontmatter("---\ntags: \"null\"\n---\n").tags,
            vec!["null"]
        );

        // Unclosed quote on status must not swallow subsequent top-level fields.
        let unclosed = parse_frontmatter(
            "---\nstatus: \"draft\nowner: Alice\ntitle: \"Keep me\"\ntags: [重要]\n---\n# Body",
        );
        assert_eq!(unclosed.title.as_deref(), Some("Keep me"));
        assert_eq!(unclosed.tags, vec!["重要"]);
    }

    #[tokio::test]
    async fn case_only_note_and_folder_renames_succeed_and_block_self_descendant() {
        let (_guard, store) = test_store();
        let notes_dir = store.notes_dir.clone();
        store
            .create(CreateInput {
                id: Some("daily-plan".into()),
                title: Some("Daily Plan".into()),
                content: Some("# Daily Plan\n\nBody\n".into()),
            })
            .await
            .unwrap();
        store
            .create(CreateInput {
                id: Some("other".into()),
                title: Some("Other".into()),
                content: Some("# Other\n".into()),
            })
            .await
            .unwrap();
        store
            .create(CreateInput {
                id: Some("projects/roadmap".into()),
                title: Some("Roadmap".into()),
                content: Some("# Roadmap\n".into()),
            })
            .await
            .unwrap();

        // Case-only note rename succeeds and updates the actual on-disk filename.
        let moved = store
            .move_note(MoveInput {
                title: None,
                id: "daily-plan".into(),
                target_id: "Daily-Plan".into(),
            })
            .await
            .unwrap();
        assert_eq!(moved.note.id, "Daily-Plan");
        let root_files: Vec<String> = fs::read_dir(&notes_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            root_files.iter().any(|name| name == "Daily-Plan.md"),
            "expected Daily-Plan.md on disk, found {root_files:?}"
        );

        // Moving onto a genuinely different existing note is still rejected.
        let err = store
            .move_note(MoveInput {
                title: None,
                id: "Daily-Plan".into(),
                target_id: "other".into(),
            })
            .await
            .unwrap_err();
        assert!(err.contains("notes_already_exists"), "got {err}");

        // Case-only folder rename succeeds and updates the actual on-disk directory name.
        let moved_folder = store
            .move_folder(MoveFolderInput {
                path: "projects".into(),
                target_path: "Projects".into(),
            })
            .await
            .unwrap();
        assert_eq!(moved_folder.path, "Projects");
        assert_eq!(moved_folder.moved_notes.len(), 1);
        assert_eq!(moved_folder.moved_notes[0].from_id, "projects/roadmap");
        assert_eq!(moved_folder.moved_notes[0].to_id, "Projects/roadmap");
        let root_dirs: Vec<String> = fs::read_dir(&notes_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            root_dirs.iter().any(|name| name == "Projects"),
            "expected Projects directory on disk, found {root_dirs:?}"
        );

        // Moving a folder into a case-folded descendant of itself is rejected on case-insensitive FS.
        if is_case_only_leaf_rename(&notes_dir.join("Projects"), &notes_dir.join("projects")) {
            let err = store
                .move_folder(MoveFolderInput {
                    path: "Projects".into(),
                    target_path: "projects/sub".into(),
                })
                .await
                .unwrap_err();
            assert!(err.contains("notes_move_folder_invalid"), "got {err}");
        }

        // Different leaf names never qualify as a case-only rename even if they share a parent.
        assert!(!is_case_only_leaf_rename(
            &notes_dir.join("Daily-Plan.md"),
            &notes_dir.join("other.md"),
        ));
        assert!(!is_case_only_leaf_rename(
            &notes_dir.join("Daily-Plan.md"),
            &notes_dir.join("DAILY-~1.md"),
        ));
    }

    #[tokio::test]
    async fn resolve_link_and_backlinks_distinguish_exact_uris_ambiguity_and_refresh_on_mutations()
    {
        use maka_notes_api::{NoteLinkMatchKind, NoteLinkSyntax};

        let (_guard, store) = test_store();

        store
            .create(CreateInput {
                id: Some("projects/roadmap".into()),
                title: Some("Roadmap".into()),
                content: Some(
                    "# Roadmap

Self link [[Roadmap]] and [[projects/roadmap]]
"
                    .into(),
                ),
            })
            .await
            .unwrap();
        store
            .create(CreateInput {
                id: Some("team/spec".into()),
                title: Some("Shared Title".into()),
                content: Some(
                    "# Shared Title

See [[projects/roadmap|Q1 Plan]]
"
                    .into(),
                ),
            })
            .await
            .unwrap();
        store
            .create(CreateInput {
                id: Some("archive/spec".into()),
                title: Some("Shared Title".into()),
                content: Some(
                    "# Shared Title

Check [Roadmap](note://projects/roadmap#top)
"
                    .into(),
                ),
            })
            .await
            .unwrap();
        store
            .create(CreateInput {
                id: Some("inbox/triage".into()),
                title: Some("Triage".into()),
                content: Some(
                    "# Triage

Ambiguous [[Shared Title]] and leaf [[roadmap]] and missing [Missing](note://Shared%20Title)
"
                    .into(),
                ),
            })
            .await
            .unwrap();

        // Exact note:// URI resolves strictly by personal id, never by title fallback.
        assert_eq!(
            store
                .resolve_link(ResolveLinkInput {
                    target: "NOTE://projects/roadmap#section".into(),
                    syntax: NoteLinkSyntax::Auto,
                })
                .await
                .unwrap(),
            ResolveLinkOutput::Resolved {
                note: store
                    .list(ListInput::default())
                    .await
                    .unwrap()
                    .notes
                    .into_iter()
                    .find(|n| n.id == "projects/roadmap")
                    .unwrap(),
                matched_by: NoteLinkMatchKind::ExactId,
            }
        );

        assert_eq!(
            store
                .resolve_link(ResolveLinkInput {
                    target: "note://Roadmap".into(),
                    syntax: NoteLinkSyntax::Auto,
                })
                .await
                .unwrap(),
            ResolveLinkOutput::Missing {
                normalized_target: "Roadmap".into(),
            }
        );

        // Duplicate symbolic title reports Ambiguous with all matching candidates.
        match store
            .resolve_link(ResolveLinkInput {
                target: "Shared Title".into(),
                syntax: NoteLinkSyntax::Wikilink,
            })
            .await
            .unwrap()
        {
            ResolveLinkOutput::Ambiguous {
                normalized_target,
                candidates,
                matched_by,
            } => {
                assert_eq!(normalized_target, "Shared Title");
                assert_eq!(matched_by, NoteLinkMatchKind::Title);
                let mut ids: Vec<String> = candidates.into_iter().map(|c| c.id).collect();
                ids.sort();
                assert_eq!(ids, vec!["archive/spec", "team/spec"]);
            }
            other => panic!("expected Ambiguous, got {other:?}"),
        }

        // Duplicate leaf id also reports Ambiguous.
        match store
            .resolve_link(ResolveLinkInput {
                target: "spec".into(),
                syntax: NoteLinkSyntax::Wikilink,
            })
            .await
            .unwrap()
        {
            ResolveLinkOutput::Ambiguous {
                matched_by,
                candidates,
                ..
            } => {
                assert_eq!(matched_by, NoteLinkMatchKind::UniqueLeafId);
                assert_eq!(candidates.len(), 2);
            }
            other => panic!("expected Ambiguous leaf, got {other:?}"),
        }

        // Backlinks for projects/roadmap include team/spec (exact id), archive/spec (note://), and inbox/triage (unique leaf/title),
        // while excluding self-references.
        let bl = store
            .backlinks(BacklinksInput {
                id: "note://projects/roadmap".into(),
            })
            .await
            .unwrap();
        assert_eq!(bl.target_id, "projects/roadmap");
        let mut bl_ids: Vec<String> = bl.backlinks.iter().map(|b| b.note.id.clone()).collect();
        bl_ids.sort();
        assert_eq!(bl_ids, vec!["archive/spec", "inbox/triage", "team/spec"]);

        // Ambiguous [[Shared Title]] in inbox/triage must not be misattributed to either duplicate target.
        let team_bl = store
            .backlinks(BacklinksInput {
                id: "team/spec".into(),
            })
            .await
            .unwrap();
        assert!(team_bl.backlinks.is_empty());

        // Editing a source note refreshes the cached link index immediately.
        store
            .edit(EditInput {
                id: "team/spec".into(),
                content: "# Shared Title

Link removed
"
                .into(),
                expected_revision: None,
            })
            .await
            .unwrap();
        let bl_after_edit = store
            .backlinks(BacklinksInput {
                id: "projects/roadmap".into(),
            })
            .await
            .unwrap();
        let mut bl_ids_after: Vec<String> = bl_after_edit
            .backlinks
            .iter()
            .map(|b| b.note.id.clone())
            .collect();
        bl_ids_after.sort();
        assert_eq!(bl_ids_after, vec!["archive/spec", "inbox/triage"]);

        // List exposes typed link_refs so cold UI caches retain note_uri vs wikilink syntax.
        let listed = store.list(ListInput::default()).await.unwrap();
        let archive_summary = listed
            .notes
            .iter()
            .find(|n| n.id == "archive/spec")
            .expect("archive/spec in list");
        assert_eq!(
            archive_summary.link_refs,
            vec![maka_notes_api::NoteLinkRef {
                syntax: NoteLinkSyntax::NoteUri,
                target: "projects/roadmap".into(),
            }]
        );

        // Hot edits increment link index version incrementally and backlinks queries stay at the same version (no rescan).
        let ver_before_edit = store.link_index_cache.version();
        store
            .edit(EditInput {
                id: "team/spec".into(),
                content: "# Shared Title\n\nBack to [[projects/roadmap]]\n".into(),
                expected_revision: None,
            })
            .await
            .unwrap();
        let ver_after_edit = store.link_index_cache.version();
        assert_eq!(ver_after_edit, ver_before_edit + 1);
        let bl_hot = store
            .backlinks(BacklinksInput {
                id: "projects/roadmap".into(),
            })
            .await
            .unwrap();
        assert_eq!(store.link_index_cache.version(), ver_after_edit);
        assert_eq!(bl_hot.backlinks.len(), 3);

        // Blocking writes populate real filesystem modified metadata in summary_cache (no forced disk re-read on next scan).
        {
            let cache_guard = store.summary_cache.lock().unwrap();
            let cached_team = cache_guard.get("team/spec").expect("team/spec cached");
            assert!(cached_team.modified.is_some());
        }

        // Notes whose ID contains '#' resolve and index accurately via percent-encoded note://C%23.
        store
            .create(CreateInput {
                id: Some("C".into()),
                title: Some("C".into()),
                content: Some(
                    "# C
"
                    .into(),
                ),
            })
            .await
            .unwrap();
        store
            .create(CreateInput {
                id: Some("C#".into()),
                title: Some("C#".into()),
                content: Some(
                    "# C#
"
                    .into(),
                ),
            })
            .await
            .unwrap();
        store
            .create(CreateInput {
                id: Some("langs/index".into()),
                title: Some("Languages".into()),
                content: Some(
                    "# Languages

See [C Sharp](note://C%23) and [Docs](note://C%23#types).
"
                    .into(),
                ),
            })
            .await
            .unwrap();

        let bl_c = store
            .backlinks(BacklinksInput { id: "C".into() })
            .await
            .unwrap();
        assert!(bl_c.backlinks.is_empty());

        let bl_cs = store
            .backlinks(BacklinksInput { id: "C#".into() })
            .await
            .unwrap();
        assert_eq!(bl_cs.backlinks.len(), 1);
        assert_eq!(bl_cs.backlinks[0].note.id, "langs/index");
    }
}
