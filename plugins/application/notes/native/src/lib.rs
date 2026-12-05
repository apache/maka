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
use futures_util::future::BoxFuture;
use maka_host_runtime::application::{
    Context, Handler, HandlerError, HandlerResult, HandlerValue, NativeActivation, NativeContext,
    NativeOwner, NativeRegistry,
};
use maka_notes_api::{
    Configuration, CreateInput, CreateOutput, DeleteInput, DeleteOutput, EXPORT, EditInput,
    EditOutput, IMPLEMENTATION, ImportAssetInput, ListInput, ListOutput, NoteAsset, NoteDocument,
    NoteSummary, ReadAssetInput, ReadAssetOutput, ReadInput, ReadOutput, ResolveAssetInput,
    ResolveAssetOutput, ResolvedAsset, StoreAssetInput, StoreAssetOutput, WatchEvent, WatchInput,
    contract,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::{Mutex, broadcast};
use tokio_util::sync::CancellationToken;

const MAX_ASSET_BYTES: usize = 20 * 1024 * 1024;
const MAX_IMPORT_VIDEO_BYTES: u64 = 100 * 1024 * 1024;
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
            ensure_dirs(&dir_for_init)
        })
        .await
        .map_err(|_| "notes_init_join_failed".to_owned())??;
        let (events, _) = broadcast::channel(128);
        Ok::<_, String>(Arc::new(NotesStore {
            root_id: root.root_id().to_owned(),
            notes_dir,
            write_lock: Mutex::new(()),
            summary_cache: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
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
}

type SummaryCache = Arc<std::sync::Mutex<BTreeMap<String, Arc<CachedSummary>>>>;

struct NotesStore {
    root_id: String,
    notes_dir: PathBuf,
    write_lock: Mutex<()>,
    summary_cache: SummaryCache,
    events: broadcast::Sender<WatchEvent>,
    stopping: CancellationToken,
}

struct Service(Arc<NotesStore>);

impl NativeOwner for Service {
    fn execution_basis(&self) -> Option<Value> {
        serde_json::to_value(&self.0.root_id).ok()
    }

    fn close(&self) -> BoxFuture<'static, Result<(), String>> {
        self.0.stopping.cancel();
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
                "read" => {
                    let input: ReadInput = serde_json::from_value(input)
                        .map_err(|e| HandlerError::from(format!("notes_read_invalid: {e}")))?;
                    let output = store.read(&input.id).await.map_err(HandlerError::from)?;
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

impl NotesStore {
    fn invalidate_summary(&self, id: &str) {
        if let Ok(mut guard) = self.summary_cache.lock() {
            guard.remove(id);
        }
    }

    async fn list(&self, input: ListInput) -> Result<ListOutput, String> {
        let dir = self.notes_dir.clone();
        let cache = self.summary_cache.clone();
        let query = input.query.map(|q| q.trim().to_lowercase());
        tokio::task::spawn_blocking(move || list_sync(&dir, &cache, query.as_deref()))
            .await
            .map_err(|_| "notes_list_join_failed".to_owned())?
    }

    async fn read(&self, id: &str) -> Result<ReadOutput, String> {
        validate_id(id)?;
        let dir = self.notes_dir.clone();
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || read_sync(&dir, &id))
            .await
            .map_err(|_| "notes_read_join_failed".to_owned())?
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
        let id_clone = id.clone();
        let note = tokio::task::spawn_blocking(move || {
            ensure_dirs(&dir)?;
            if note_path(&dir, &id_clone).exists() {
                return Err(format!(
                    "notes_already_exists: note `{id_clone}` already exists; use NoteEdit with expectedRevision"
                ));
            }
            write_note_sync(&dir, &id_clone, &content)
        })
        .await
        .map_err(|_| "notes_create_join_failed".to_owned())??;
        self.invalidate_summary(&note.id);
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
            let updated = write_note_sync(&dir, &id, &content)?;
            Ok(EditOutput::Updated { note: updated })
        })
        .await
        .map_err(|_| "notes_edit_join_failed".to_owned())??;
        if let EditOutput::Updated { ref note } = outcome {
            self.invalidate_summary(&note.id);
            let _ = self.events.send(WatchEvent::Changed {
                id: note.id.clone(),
                revision: note.revision.clone(),
            });
        }
        Ok(outcome)
    }

    async fn delete(&self, id: &str) -> Result<DeleteOutput, String> {
        validate_id(id)?;
        let _guard = self.write_lock.lock().await;
        let dir = self.notes_dir.clone();
        let id_owned = id.to_owned();
        let deleted = tokio::task::spawn_blocking(move || {
            let path = note_path(&dir, &id_owned);
            let deleted_content = fs::read_to_string(&path).ok();
            match fs::remove_file(&path) {
                Ok(()) => {
                    if let Some(content) = deleted_content {
                        gc_orphaned_assets_sync(&dir, &content);
                    }
                    Ok(true)
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
                Err(err) => Err(format!("notes_delete_failed: {err}")),
            }
        })
        .await
        .map_err(|_| "notes_delete_join_failed".to_owned())??;
        if deleted {
            self.invalidate_summary(id);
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
        if bytes.len() > MAX_ASSET_BYTES {
            return Err("notes_asset_too_large".into());
        }
        let ext = extension_for_mime(&mime, input.filename.as_deref());
        let hash = hex::encode(Sha256::digest(&bytes));
        let asset_id = format!("{hash}.{ext}");
        let byte_length = bytes.len() as u64;
        let dir = self.notes_dir.clone();
        let id_clone = asset_id.clone();
        let mime_clone = mime.clone();
        let pinned = input.pinned;
        tokio::task::spawn_blocking(move || {
            store_asset_sync(&dir, &id_clone, &mime_clone, &bytes, pinned)
        })
        .await
        .map_err(|_| "notes_store_asset_join_failed".to_owned())??;
        let playback_url = Some(file_url_for_path(
            &self.notes_dir.join("assets").join(&asset_id),
        ));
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
        let pinned = input.pinned;
        tokio::task::spawn_blocking(move || import_asset_sync(&dir, &raw_path, pinned))
            .await
            .map_err(|_| "notes_import_asset_join_failed".to_owned())?
    }

    async fn read_asset(&self, id: &str) -> Result<ReadAssetOutput, String> {
        validate_asset_id(id)?;
        let dir = self.notes_dir.clone();
        let id_owned = id.to_owned();
        tokio::task::spawn_blocking(move || read_asset_sync(&dir, &id_owned))
            .await
            .map_err(|_| "notes_read_asset_join_failed".to_owned())?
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

fn validate_id(id: &str) -> Result<(), String> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(format!("notes_invalid_id: {id}"));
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
    notes_dir.join(format!("{id}.md"))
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
    file.write_all(bytes)
        .map_err(|e| format!("notes_tmp_write_failed: {e}"))?;
    file.sync_all()
        .map_err(|e| format!("notes_tmp_sync_failed: {e}"))?;
    drop(file);
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("notes_rename_failed: {e}")
    })
}

fn write_note_sync(notes_dir: &Path, id: &str, content: &str) -> Result<NoteDocument, String> {
    let path = note_path(notes_dir, id);
    write_atomic(&path, content.as_bytes())?;
    let meta = fs::metadata(&path).map_err(|e| format!("notes_stat_failed: {e}"))?;
    let title = extract_title(content, "Untitled");
    Ok(NoteDocument {
        id: id.to_owned(),
        title,
        uri: format!("note://{id}"),
        content: content.to_owned(),
        revision: revision_of(content),
        updated_at: mtime_ms(&meta),
    })
}

fn read_sync(notes_dir: &Path, id: &str) -> Result<ReadOutput, String> {
    let path = note_path(notes_dir, id);
    let content = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ReadOutput { note: None });
        }
        Err(err) => return Err(format!("notes_read_failed: {err}")),
    };
    let meta = fs::metadata(&path).map_err(|e| format!("notes_stat_failed: {e}"))?;
    let title = extract_title(&content, "Untitled");
    Ok(ReadOutput {
        note: Some(NoteDocument {
            id: id.to_owned(),
            title,
            uri: format!("note://{id}"),
            revision: revision_of(&content),
            content,
            updated_at: mtime_ms(&meta),
        }),
    })
}

fn list_sync(
    notes_dir: &Path,
    cache: &std::sync::Mutex<BTreeMap<String, Arc<CachedSummary>>>,
    query: Option<&str>,
) -> Result<ListOutput, String> {
    ensure_dirs(notes_dir)?;
    let entries = fs::read_dir(notes_dir).map_err(|e| format!("notes_readdir_failed: {e}"))?;
    let snapshot = cache.lock().map(|g| g.clone()).unwrap_or_default();
    let mut next_cache: BTreeMap<String, Arc<CachedSummary>> = BTreeMap::new();
    let mut notes = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if ext != "md" {
            continue;
        }
        let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if validate_id(id).is_err() {
            continue;
        }
        let Ok(fs_meta) = fs::metadata(&path) else {
            continue;
        };
        let modified = fs_meta.modified().ok();
        let len = fs_meta.len();
        let cached = match snapshot.get(id) {
            Some(hit) if hit.modified == modified && hit.len == len => Arc::clone(hit),
            _ => {
                let Ok(content) = fs::read_to_string(&path) else {
                    continue;
                };
                let parsed = parse_frontmatter(&content);
                let title = extract_title(&content, "Untitled");
                let search_haystack = format!(
                    "{}\n{}\n{}",
                    title.to_lowercase(),
                    parsed.tags.join(" ").to_lowercase(),
                    content.to_lowercase()
                );
                Arc::new(CachedSummary {
                    modified,
                    len,
                    summary: NoteSummary {
                        id: id.to_owned(),
                        title,
                        uri: format!("note://{id}"),
                        status: parsed.status,
                        tags: parsed.tags,
                        priority: parsed.priority,
                        links: extract_wikilinks(&content),
                        revision: revision_of(&content),
                        updated_at: mtime_ms(&fs_meta),
                    },
                    search_haystack,
                })
            }
        };
        let matches = match query {
            Some(q) if !q.is_empty() => cached.search_haystack.contains(q),
            _ => true,
        };
        if matches {
            notes.push(cached.summary.clone());
        }
        next_cache.insert(id.to_owned(), cached);
    }
    if let Ok(mut guard) = cache.lock() {
        *guard = next_cache;
    }
    notes.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(ListOutput { notes })
}

fn decode_percent_uri_path(raw: &str) -> String {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix("file://localhost")
        .or_else(|| trimmed.strip_prefix("file://"))
        .unwrap_or(trimmed);
    let mut bytes = Vec::with_capacity(stripped.len());
    let src = stripped.as_bytes();
    let mut i = 0;
    while i < src.len() {
        if src[i] == b'%' && i + 2 < src.len() {
            if let Ok(hex_str) = std::str::from_utf8(&src[i + 1..i + 3])
                && let Ok(val) = u8::from_str_radix(hex_str, 16)
            {
                bytes.push(val);
                i += 3;
                continue;
            }
        }
        bytes.push(src[i]);
        i += 1;
    }
    let decoded = String::from_utf8_lossy(&bytes).into_owned();
    #[cfg(windows)]
    if decoded.starts_with('/') && decoded.as_bytes().get(2) == Some(&b':') {
        return decoded[1..].to_owned();
    }
    decoded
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

fn migrate_legacy_dir_once(legacy_dir: &Path, notes_dir: &Path) -> Result<(), String> {
    if notes_dir.exists() || !legacy_dir.is_dir() {
        return Ok(());
    }
    if let Some(parent) = notes_dir.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("notes_migrate_parent_failed: {e}"))?;
    }
    fs::rename(legacy_dir, notes_dir).map_err(|e| format!("notes_migrate_rename_failed: {e}"))
}

fn pin_asset_sync(assets_dir: &Path, asset_id: &str) -> Result<(), String> {
    let pin_path = assets_dir.join(format!("{asset_id}.pinned"));
    if !pin_path.exists() {
        write_atomic(&pin_path, b"1")?;
    }
    Ok(())
}

fn import_asset_sync(
    notes_dir: &Path,
    raw_path: &str,
    pinned: bool,
) -> Result<StoreAssetOutput, String> {
    let decoded = decode_percent_uri_path(raw_path);
    let src = PathBuf::from(&decoded);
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
    let max_bytes = if mime.starts_with("video/") {
        MAX_IMPORT_VIDEO_BYTES
    } else {
        MAX_ASSET_BYTES as u64
    };
    let byte_length = meta.len();
    if byte_length == 0 {
        return Err("notes_asset_empty".into());
    }
    if byte_length > max_bytes {
        return Err("notes_asset_too_large".into());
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
    if final_path.exists() {
        let _ = fs::remove_file(&tmp_path);
    } else {
        fs::rename(&tmp_path, &final_path).map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            format!("notes_import_rename: {e}")
        })?;
    }
    let mime_path = assets_dir.join(format!("{asset_id}.mime"));
    if !mime_path.exists() {
        write_atomic(&mime_path, mime.as_bytes())?;
    }
    if pinned {
        pin_asset_sync(&assets_dir, &asset_id)?;
    }
    Ok(StoreAssetOutput {
        uri: format!("note-asset://{asset_id}"),
        id: asset_id,
        mime_type: mime.to_owned(),
        byte_length,
        playback_url: Some(file_url_for_path(&final_path)),
    })
}

fn file_url_for_path(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let mut encoded = String::with_capacity(raw.len() + 16);
    if raw.starts_with('/') {
        encoded.push_str("file://");
    } else {
        encoded.push_str("file:///");
    }
    for byte in raw.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' | b':' => {
                encoded.push(*byte as char);
            }
            b => {
                encoded.push('%');
                let hex_chars = b"0123456789ABCDEF";
                encoded.push(hex_chars[(b >> 4) as usize] as char);
                encoded.push(hex_chars[(b & 0x0f) as usize] as char);
            }
        }
    }
    encoded
}

fn store_asset_sync(
    notes_dir: &Path,
    asset_id: &str,
    mime: &str,
    bytes: &[u8],
    pinned: bool,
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
    if pinned {
        pin_asset_sync(&assets_dir, asset_id)?;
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
            playback_url: file_url_for_path(&asset_path),
        }),
    })
}

fn read_asset_sync(notes_dir: &Path, asset_id: &str) -> Result<ReadAssetOutput, String> {
    let asset_path = notes_dir.join("assets").join(asset_id);
    let bytes = match fs::read(&asset_path) {
        Ok(b) => b,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ReadAssetOutput { asset: None });
        }
        Err(err) => return Err(format!("notes_read_asset_failed: {err}")),
    };
    let mime_path = notes_dir.join("assets").join(format!("{asset_id}.mime"));
    let ext = asset_id.split_once('.').map(|(_, e)| e).unwrap_or("");
    let mime_type = fs::read_to_string(&mime_path)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| mime_for_extension(ext).to_owned());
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
        if trimmed == "---" {
            let fm = &rest[..offset];
            let body = &rest[offset + line.len()..];
            return (Some(fm), body);
        }
        offset += line.len();
    }
    (None, normalized)
}

fn parse_frontmatter(raw: &str) -> ParsedMeta {
    let (fm, _) = split_frontmatter(raw);
    let mut status = "todo".to_owned();
    let mut tags = Vec::new();
    let mut priority = None;
    let mut title = None;

    if let Some(fm) = fm {
        let mut in_tags = false;
        for line in fm.lines() {
            let trimmed = line.trim();
            if in_tags {
                if let Some(item) = trimmed.strip_prefix("- ") {
                    let clean = item.trim().trim_matches(['"', '\'']);
                    if !clean.is_empty() {
                        tags.push(clean.to_owned());
                    }
                    continue;
                } else if !trimmed.is_empty() {
                    in_tags = false;
                }
            }
            if let Some((key, val)) = trimmed.split_once(':') {
                let k = key.trim().to_ascii_lowercase();
                let v = val.trim();
                match k.as_str() {
                    "title" => {
                        let clean = v.trim_matches(['"', '\'']);
                        if !clean.is_empty() {
                            title = Some(clean.to_owned());
                        }
                    }
                    "status" => {
                        let lower = v.trim_matches(['"', '\'']).to_ascii_lowercase();
                        status = match lower.as_str() {
                            "done" | "completed" | "complete" => "done".into(),
                            "in-progress" | "in_progress" | "in progress" | "doing" | "active" => {
                                "in-progress".into()
                            }
                            _ => "todo".into(),
                        };
                    }
                    "priority" => {
                        let clean = v.trim_matches(['"', '\'']).trim();
                        if !clean.is_empty() {
                            priority = Some(clean.to_owned());
                        }
                    }
                    "tags" => {
                        if v.is_empty() {
                            in_tags = true;
                        } else if let Some(inner) =
                            v.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
                        {
                            for part in inner.split(',') {
                                let clean = part.trim().trim_matches(['"', '\'']);
                                if !clean.is_empty() {
                                    tags.push(clean.to_owned());
                                }
                            }
                        } else {
                            let clean = v.trim_matches(['"', '\'']);
                            if !clean.is_empty() {
                                tags.push(clean.to_owned());
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    ParsedMeta {
        status,
        tags,
        priority,
        title,
    }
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

fn extract_wikilinks(raw: &str) -> Vec<String> {
    let (_, body) = split_frontmatter(raw);
    let mut out = Vec::new();
    let mut in_fence = false;
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let mut rest = line;
        while let Some(start) = rest.find("[[") {
            rest = &rest[start + 2..];
            let Some(end) = rest.find("]]") else { break };
            let target = rest[..end].split('|').next().unwrap_or("").trim();
            if !target.is_empty()
                && !out
                    .iter()
                    .any(|existing: &String| existing.eq_ignore_ascii_case(target))
            {
                out.push(target.to_owned());
            }
            rest = &rest[end + 2..];
        }
    }
    out
}

fn extract_note_asset_ids(content: &str) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    let mut rest = content;
    while let Some(pos) = rest.find("note-asset://") {
        let after = &rest[pos + "note-asset://".len()..];
        let end = after
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_'))
            .unwrap_or(after.len());
        let candidate = &after[..end];
        if validate_asset_id(candidate).is_ok() {
            out.insert(candidate.to_owned());
        }
        rest = &after[end..];
    }
    out
}

/// Deletes managed assets referenced by a deleted note once verified unreferenced
/// by every remaining note in this plugin directory.
fn gc_orphaned_assets_sync(notes_dir: &Path, deleted_content: &str) {
    let mut candidates = extract_note_asset_ids(deleted_content);
    if candidates.is_empty() {
        return;
    }
    if let Ok(entries) = fs::read_dir(notes_dir) {
        for entry in entries.flatten() {
            if candidates.is_empty() {
                return;
            }
            let path = entry.path();
            if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            if let Ok(other) = fs::read_to_string(&path) {
                let referenced = extract_note_asset_ids(&other);
                candidates.retain(|id| !referenced.contains(id));
            }
        }
    }
    let assets_dir = notes_dir.join("assets");
    for asset_id in candidates {
        // Never remove assets pinned by workspace Markdown files outside this directory.
        if assets_dir.join(format!("{asset_id}.pinned")).exists() {
            continue;
        }
        let _ = fs::remove_file(assets_dir.join(&asset_id));
        let _ = fs::remove_file(assets_dir.join(format!("{asset_id}.mime")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_store(dir: &Path) -> NotesStore {
        let (events, _) = broadcast::channel(32);
        NotesStore {
            root_id: "test-root".into(),
            notes_dir: dir.to_path_buf(),
            write_lock: Mutex::new(()),
            summary_cache: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
            events,
            stopping: CancellationToken::new(),
        }
    }

    #[tokio::test]
    async fn crud_optimistic_concurrency_and_watch_broadcast() {
        let tmp = tempfile::tempdir().unwrap();
        let store = test_store(&tmp.path().join("notes"));
        let mut rx = store.events.subscribe();

        let created = store
            .create(CreateInput {
                id: Some("spec-1".into()),
                title: Some("Stage Spec".into()),
                content: Some("---\nstatus: in-progress\npriority: high\ntags:\n  - stage\n  - notes\n---\n# Stage Spec\n\nSee [[Architecture]].\n".into()),
            })
            .await
            .unwrap();
        assert_eq!(created.note.id, "spec-1");
        assert_eq!(created.note.title, "Stage Spec");
        assert_eq!(created.note.uri, "note://spec-1");
        let ev1 = rx.recv().await.unwrap();
        assert_eq!(
            ev1,
            WatchEvent::Changed {
                id: "spec-1".into(),
                revision: created.note.revision.clone()
            }
        );

        let listed = store
            .list(ListInput {
                query: Some("stage".into()),
            })
            .await
            .unwrap();
        assert_eq!(listed.notes.len(), 1);
        assert_eq!(listed.notes[0].status, "in-progress");
        assert_eq!(listed.notes[0].tags, vec!["stage", "notes"]);
        assert_eq!(listed.notes[0].priority.as_deref(), Some("high"));
        assert_eq!(listed.notes[0].links, vec!["Architecture"]);

        // Duplicate NoteCreate with an existing id must fail without overwriting existing content
        let dup_err = store
            .create(CreateInput {
                id: Some("spec-1".into()),
                title: Some("Overwrite Attempt".into()),
                content: Some("# Clobbered".into()),
            })
            .await
            .unwrap_err();
        assert!(dup_err.contains("notes_already_exists"), "{dup_err}");
        let untouched = store.read("spec-1").await.unwrap().note.unwrap();
        assert_eq!(untouched.revision, created.note.revision);

        // Stale revision must conflict without overwriting
        let conflict = store
            .edit(EditInput {
                id: "spec-1".into(),
                content: "# Stale".into(),
                expected_revision: Some("wrong-rev".into()),
            })
            .await
            .unwrap();
        assert!(matches!(conflict, EditOutput::Conflict { .. }));

        // Matching revision succeeds
        let updated = store
            .edit(EditInput {
                id: "spec-1".into(),
                content: "# Stage Spec v2\n".into(),
                expected_revision: Some(created.note.revision.clone()),
            })
            .await
            .unwrap();
        assert!(matches!(updated, EditOutput::Updated { .. }));

        let del = store.delete("spec-1").await.unwrap();
        assert!(del.deleted);
        assert!(store.read("spec-1").await.unwrap().note.is_none());
    }

    #[tokio::test]
    async fn asset_dedup_roundtrip_and_path_traversal_rejection() {
        let tmp = tempfile::tempdir().unwrap();
        let store = test_store(&tmp.path().join("notes"));

        assert!(store.read("../secret").await.is_err());
        assert!(store.read_asset("../etc/passwd").await.is_err());

        let payload = base64::engine::general_purpose::STANDARD.encode(b"fake-png-bytes");
        let a1 = store
            .store_asset(StoreAssetInput {
                mime_type: "image/png".into(),
                data_base64: payload.clone(),
                filename: Some("clip.png".into()),
                pinned: false,
            })
            .await
            .unwrap();
        let a2 = store
            .store_asset(StoreAssetInput {
                mime_type: "image/png".into(),
                data_base64: payload,
                filename: None,
                pinned: false,
            })
            .await
            .unwrap();
        assert_eq!(a1.id, a2.id);
        assert!(a1.uri.starts_with("note-asset://"));
        assert!(a1.id.ends_with(".png"));

        let loaded = store.read_asset(&a1.id).await.unwrap().asset.unwrap();
        assert_eq!(loaded.mime_type, "image/png");
        assert_eq!(loaded.byte_length, 14);

        let dropped = tmp.path().join("my clip.png");
        fs::write(&dropped, b"fake-png-bytes").unwrap();
        let file_uri = format!("file://{}", dropped.to_string_lossy().replace(' ', "%20"));
        let imported = store
            .import_asset(ImportAssetInput {
                path: file_uri,
                pinned: false,
            })
            .await
            .unwrap();
        assert_eq!(imported.id, a1.id);
        assert_eq!(imported.uri, a1.uri);
    }

    #[tokio::test]
    async fn delete_note_gcs_only_unreferenced_unpinned_assets() {
        let tmp = tempfile::tempdir().unwrap();
        let notes_dir = tmp.path().join("notes");
        let store = test_store(&notes_dir);

        let only_a = store
            .store_asset(StoreAssetInput {
                mime_type: "image/png".into(),
                data_base64: base64::engine::general_purpose::STANDARD.encode(b"only-in-a"),
                filename: Some("a.png".into()),
                pinned: false,
            })
            .await
            .unwrap();
        let shared = store
            .store_asset(StoreAssetInput {
                mime_type: "image/png".into(),
                data_base64: base64::engine::general_purpose::STANDARD.encode(b"shared-ab"),
                filename: Some("shared.png".into()),
                pinned: false,
            })
            .await
            .unwrap();
        let unrelated = store
            .store_asset(StoreAssetInput {
                mime_type: "image/png".into(),
                data_base64: base64::engine::general_purpose::STANDARD.encode(b"in-flight"),
                filename: Some("inflight.png".into()),
                pinned: false,
            })
            .await
            .unwrap();
        // Same image inserted into a personal note first, then also into a workspace README (pinned).
        let ws_bytes = base64::engine::general_purpose::STANDARD.encode(b"shared-with-readme");
        let in_personal = store
            .store_asset(StoreAssetInput {
                mime_type: "image/png".into(),
                data_base64: ws_bytes.clone(),
                filename: Some("diagram.png".into()),
                pinned: false,
            })
            .await
            .unwrap();
        let in_workspace = store
            .store_asset(StoreAssetInput {
                mime_type: "image/png".into(),
                data_base64: ws_bytes,
                filename: Some("diagram.png".into()),
                pinned: true,
            })
            .await
            .unwrap();
        assert_eq!(in_personal.id, in_workspace.id);

        store
            .create(CreateInput {
                id: Some("note-a".into()),
                title: Some("Note A".into()),
                content: Some(format!(
                    "![a]({})\n![s]({})\n![w]({})",
                    only_a.uri, shared.uri, in_personal.uri
                )),
            })
            .await
            .unwrap();
        store
            .create(CreateInput {
                id: Some("note-b".into()),
                title: Some("Note B".into()),
                content: Some(format!("![s]({})", shared.uri)),
            })
            .await
            .unwrap();

        assert!(store.delete("note-a").await.unwrap().deleted);

        // Unreferenced personal-only asset + its .mime sidecar are reclaimed.
        assert!(!notes_dir.join("assets").join(&only_a.id).exists());
        assert!(
            !notes_dir
                .join("assets")
                .join(format!("{}.mime", only_a.id))
                .exists()
        );
        // Shared personal asset survives intact.
        assert!(notes_dir.join("assets").join(&shared.id).exists());
        // Unrelated in-flight asset is untouched.
        assert!(notes_dir.join("assets").join(&unrelated.id).exists());
        // Workspace-pinned asset survives even after the only personal note referencing it is deleted.
        assert!(notes_dir.join("assets").join(&in_workspace.id).exists());
    }

    #[test]
    fn migrate_legacy_dir_moves_once_without_overwriting() {
        let tmp = tempfile::tempdir().unwrap();
        let legacy = tmp.path().join("notes");
        let target = tmp.path().join("plugin-data").join("abc123");
        fs::create_dir_all(legacy.join("assets")).unwrap();
        fs::write(
            legacy.join("n-1.md"),
            "# Old Note
",
        )
        .unwrap();

        migrate_legacy_dir_once(&legacy, &target).unwrap();
        assert!(!legacy.exists());
        assert_eq!(
            fs::read_to_string(target.join("n-1.md")).unwrap(),
            "# Old Note
"
        );

        // Subsequent runs when target already exists never clobber it.
        fs::create_dir_all(&legacy).unwrap();
        fs::write(
            legacy.join("n-1.md"),
            "# Stale
",
        )
        .unwrap();
        migrate_legacy_dir_once(&legacy, &target).unwrap();
        assert_eq!(
            fs::read_to_string(target.join("n-1.md")).unwrap(),
            "# Old Note
"
        );
    }
}
