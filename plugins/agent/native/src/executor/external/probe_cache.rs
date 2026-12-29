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

use super::*;
use maka_agent_api::external::ExternalUsageLimits;
use std::{
    fs::{self, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const CACHE_FILE_NAME: &str = ".external-probe-cache-v1.json";
const CACHE_VERSION: u32 = 1;
const MAX_CACHE_FILE_BYTES: usize = 2 * 1024 * 1024;
const MAX_FINGERPRINT_BYTES: u64 = 1024 * 1024;
const FINGERPRINT_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ProbeFingerprint {
    pub runtime: String,
    pub binary_path: String,
    pub binary_mtime_secs: u64,
    pub binary_mtime_nanos: u32,
    pub binary_size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_digest: Option<String>,
    pub config_digest: String,
}

impl ProbeFingerprint {
    pub(super) fn same_config(&self, other: &Self) -> bool {
        self.runtime == other.runtime && self.config_digest == other.config_digest
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PersistedEntry {
    fingerprint: ProbeFingerprint,
    cached_at_unix_ms: u64,
    snapshot: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PersistedProbeFile {
    version: u32,
    root_id: String,
    #[serde(default)]
    catalog: Vec<PersistedEntry>,
    #[serde(default)]
    usage_limits: Vec<PersistedEntry>,
}

impl PersistedProbeFile {
    fn empty(root_id: &str) -> Self {
        Self {
            version: CACHE_VERSION,
            root_id: root_id.to_owned(),
            catalog: Vec::new(),
            usage_limits: Vec::new(),
        }
    }
}

struct ProbeCacheState {
    loaded: bool,
    file: PersistedProbeFile,
}

pub(super) struct ProbeCache {
    root_path: PathBuf,
    root_id: String,
    state: tokio::sync::Mutex<ProbeCacheState>,
}

impl ProbeCache {
    pub(super) fn new(root_path: PathBuf, root_id: String) -> Self {
        let file = PersistedProbeFile::empty(&root_id);
        Self {
            root_path,
            root_id,
            state: tokio::sync::Mutex::new(ProbeCacheState {
                loaded: false,
                file,
            }),
        }
    }

    pub(super) fn file_path(&self) -> PathBuf {
        self.root_path.join(CACHE_FILE_NAME)
    }

    async fn ensure_loaded(&self, state: &mut ProbeCacheState) {
        if state.loaded {
            return;
        }
        let path = self.file_path();
        let root_id = self.root_id.clone();
        let loaded = tokio::task::spawn_blocking(move || load_disk_file(&path, &root_id))
            .await
            .ok()
            .flatten();
        state.loaded = true;
        if let Some(file) = loaded {
            state.file = file;
        }
    }

    pub(super) async fn get_catalog(&self, fingerprint: &ProbeFingerprint) -> Option<Value> {
        let mut state = self.state.lock().await;
        self.ensure_loaded(&mut state).await;
        state
            .file
            .catalog
            .iter()
            .find(|entry| entry.fingerprint.same_config(fingerprint))
            .map(|entry| entry.snapshot.clone())
    }

    pub(super) async fn get_usage_limits(&self, fingerprint: &ProbeFingerprint) -> Option<Value> {
        fingerprint.content_digest.as_ref()?;
        let mut state = self.state.lock().await;
        self.ensure_loaded(&mut state).await;
        state
            .file
            .usage_limits
            .iter()
            .find(|entry| &entry.fingerprint == fingerprint)
            .map(|entry| entry.snapshot.clone())
    }

    pub(super) async fn store_catalog(
        &self,
        fingerprint: ProbeFingerprint,
        snapshot: &Value,
        stop: &CancellationToken,
    ) {
        let Some(validated) = validate_catalog_snapshot(&fingerprint.runtime, snapshot) else {
            return;
        };
        self.store_entry(true, fingerprint, validated, stop).await;
    }

    pub(super) async fn store_usage_limits(
        &self,
        fingerprint: ProbeFingerprint,
        snapshot: &Value,
        stop: &CancellationToken,
    ) {
        if fingerprint.content_digest.is_none() {
            return;
        }
        let Some(validated) = validate_usage_limits_snapshot(snapshot) else {
            return;
        };
        self.store_entry(false, fingerprint, validated, stop).await;
    }

    async fn store_entry(
        &self,
        is_catalog: bool,
        fingerprint: ProbeFingerprint,
        snapshot: Value,
        stop: &CancellationToken,
    ) {
        if stop.is_cancelled() {
            return;
        }
        let mut state = self.state.lock().await;
        if stop.is_cancelled() {
            return;
        }
        self.ensure_loaded(&mut state).await;
        if stop.is_cancelled() {
            return;
        }
        let entry = PersistedEntry {
            fingerprint,
            cached_at_unix_ms: now_unix_ms(),
            snapshot,
        };
        if is_catalog {
            upsert_entry(&mut state.file.catalog, entry);
        } else {
            upsert_entry(&mut state.file.usage_limits, entry);
        }
        let Some(bytes) = serialize_bounded(&mut state.file) else {
            return;
        };
        let root_path = self.root_path.clone();
        let stop_flag = stop.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if stop_flag.is_cancelled() {
                return;
            }
            if let Err(error) = write_atomic(&root_path, CACHE_FILE_NAME, &bytes) {
                tracing::debug!(%error, "Failed to persist external probe cache");
            }
        })
        .await;
    }
}

struct InspectedFile {
    path: String,
    size: u64,
    mtime_secs: u64,
    mtime_nanos: u32,
}

struct InspectedProbeFiles {
    binary: InspectedFile,
    entrypoint: Option<(String, u64, u64, u32)>,
    content_digest: Option<String>,
}

pub(super) async fn compute_fingerprint(
    runtime: &ExternalRuntime,
    display_name: &str,
    command: &NativeCommand,
    cwd: &str,
) -> Option<ProbeFingerprint> {
    let runtime::Resolution::Native(resolved) = runtime::resolve(command, cwd).await else {
        return None;
    };
    let executable = resolved.executable;
    let script_candidate =
        script_entrypoint_candidate(command, resolved.shim_target.as_deref(), cwd);
    let inspected = tokio::task::spawn_blocking(move || {
        inspect_probe_files(&executable, script_candidate.as_deref())
    })
    .await
    .ok()??;

    // Hash command.env instead of storing it so configured credentials never touch disk.
    let digest_input = serde_json::to_vec(&(
        "maka.external-probe-config.v1",
        runtime.as_str(),
        display_name,
        cwd,
        &command.executable,
        &resolved.prefix_args,
        &command.args,
        &command.env,
        &inspected.entrypoint,
    ))
    .ok()?;
    let config_digest = hex::encode(Sha256::digest(digest_input));

    Some(ProbeFingerprint {
        runtime: runtime.as_str().to_owned(),
        binary_path: inspected.binary.path,
        binary_mtime_secs: inspected.binary.mtime_secs,
        binary_mtime_nanos: inspected.binary.mtime_nanos,
        binary_size: inspected.binary.size,
        content_digest: inspected.content_digest,
        config_digest,
    })
}

fn inspect_probe_files(
    executable: &Path,
    script_candidate: Option<&Path>,
) -> Option<InspectedProbeFiles> {
    let mut digest = Some(Sha256::new());
    let mut buf = vec![0u8; FINGERPRINT_CHUNK_BYTES];
    let binary = inspect_file(executable, &mut digest, &mut buf)?;
    let entrypoint = script_candidate
        .and_then(|candidate| inspect_file(candidate, &mut digest, &mut buf))
        .map(|file| (file.path, file.size, file.mtime_secs, file.mtime_nanos));
    let content_digest = digest.map(|hasher| hex::encode(hasher.finalize()));
    Some(InspectedProbeFiles {
        binary,
        entrypoint,
        content_digest,
    })
}

fn inspect_file(path: &Path, digest: &mut Option<Sha256>, buf: &mut [u8]) -> Option<InspectedFile> {
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    match fs::File::open(&canonical) {
        Ok(mut file) => {
            let metadata = file.metadata().ok()?;
            if !metadata.is_file() {
                return None;
            }
            let size = metadata.len();
            let modified = metadata.modified().ok()?;
            let modified_since_epoch = modified.duration_since(UNIX_EPOCH).ok()?;
            if let Some(hasher) = digest.as_mut()
                && hash_open_file(hasher, &mut file, size, modified, buf).is_none()
            {
                *digest = None;
            }
            Some(InspectedFile {
                path: canonical.to_string_lossy().into_owned(),
                size,
                mtime_secs: modified_since_epoch.as_secs(),
                mtime_nanos: modified_since_epoch.subsec_nanos(),
            })
        }
        Err(_) => {
            let metadata = fs::metadata(&canonical).ok()?;
            if !metadata.is_file() {
                return None;
            }
            let size = metadata.len();
            let modified_since_epoch = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
            *digest = None;
            Some(InspectedFile {
                path: canonical.to_string_lossy().into_owned(),
                size,
                mtime_secs: modified_since_epoch.as_secs(),
                mtime_nanos: modified_since_epoch.subsec_nanos(),
            })
        }
    }
}

fn hash_open_file(
    digest: &mut Sha256,
    file: &mut fs::File,
    size: u64,
    modified: SystemTime,
    buf: &mut [u8],
) -> Option<()> {
    let chunk_size = buf.len();
    let sample_bytes = chunk_size as u64;
    if size <= MAX_FINGERPRINT_BYTES {
        digest.update(b"full");
        digest.update(size.to_le_bytes());
        let mut remaining = size;
        while remaining > 0 {
            let to_read = usize::try_from(remaining)
                .unwrap_or(chunk_size)
                .min(chunk_size);
            file.read_exact(&mut buf[..to_read]).ok()?;
            digest.update(&buf[..to_read]);
            remaining -= to_read as u64;
        }
    } else {
        digest.update(b"sampled");
        digest.update(size.to_le_bytes());
        let last = size - sample_bytes;
        for offset in [0, last / 2, last] {
            file.seek(SeekFrom::Start(offset)).ok()?;
            file.read_exact(buf).ok()?;
            digest.update(&*buf);
        }
    }
    let after = file.metadata().ok()?;
    (after.len() == size && after.modified().ok() == Some(modified)).then_some(())
}

fn script_entrypoint_candidate(
    command: &NativeCommand,
    shim_target: Option<&Path>,
    cwd: &str,
) -> Option<PathBuf> {
    if let Some(target) = shim_target {
        return Some(target.to_path_buf());
    }
    let first_arg = command.args.first()?;
    if first_arg.is_empty() || first_arg.starts_with('-') {
        return None;
    }
    let raw = Path::new(first_arg);
    Some(if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        Path::new(cwd).join(raw)
    })
}

fn upsert_entry(entries: &mut Vec<PersistedEntry>, entry: PersistedEntry) {
    entries.retain(|existing| !existing.fingerprint.same_config(&entry.fingerprint));
    entries.push(entry);
}

fn serialize_bounded(file: &mut PersistedProbeFile) -> Option<Vec<u8>> {
    loop {
        let bytes = serde_json::to_vec(file).ok()?;
        if bytes.len() <= MAX_CACHE_FILE_BYTES {
            return Some(bytes);
        }
        let oldest_catalog = file
            .catalog
            .iter()
            .enumerate()
            .min_by_key(|(_, e)| e.cached_at_unix_ms)
            .map(|(idx, e)| (idx, e.cached_at_unix_ms));
        let oldest_usage = file
            .usage_limits
            .iter()
            .enumerate()
            .min_by_key(|(_, e)| e.cached_at_unix_ms)
            .map(|(idx, e)| (idx, e.cached_at_unix_ms));
        match (oldest_catalog, oldest_usage) {
            (Some((ci, ct)), Some((ui, ut))) => {
                if ct <= ut {
                    file.catalog.remove(ci);
                } else {
                    file.usage_limits.remove(ui);
                }
            }
            (Some((ci, _)), None) => {
                file.catalog.remove(ci);
            }
            (None, Some((ui, _))) => {
                file.usage_limits.remove(ui);
            }
            (None, None) => return None,
        }
    }
}

fn load_disk_file(path: &Path, expected_root_id: &str) -> Option<PersistedProbeFile> {
    let metadata = fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_CACHE_FILE_BYTES as u64 {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    if bytes.len() > MAX_CACHE_FILE_BYTES {
        return None;
    }
    let mut parsed: PersistedProbeFile = match serde_json::from_slice(&bytes) {
        Ok(parsed) => parsed,
        Err(error) => {
            tracing::warn!(%error, "Ignoring corrupted external probe cache JSON");
            return None;
        }
    };
    if parsed.version != CACHE_VERSION || parsed.root_id != expected_root_id {
        return None;
    }
    parsed.catalog.retain_mut(|entry| {
        match validate_catalog_snapshot(&entry.fingerprint.runtime, &entry.snapshot) {
            Some(validated) => {
                entry.snapshot = validated;
                true
            }
            None => false,
        }
    });
    parsed.usage_limits.retain_mut(|entry| {
        if entry.fingerprint.content_digest.is_none() {
            return false;
        }
        match validate_usage_limits_snapshot(&entry.snapshot) {
            Some(validated) => {
                entry.snapshot = validated;
                true
            }
            None => false,
        }
    });
    Some(parsed)
}

fn write_atomic(dir: &Path, filename: &str, bytes: &[u8]) -> std::io::Result<()> {
    let tmp_path = dir.join(format!("{filename}.tmp.{}", uuid::Uuid::new_v4().simple()));
    let dst_path = dir.join(filename);

    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let write_result = (|| -> std::io::Result<()> {
        let mut file = options.open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_data()?;
        drop(file);
        fs::rename(&tmp_path, &dst_path)
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_result
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |dur| u64::try_from(dur.as_millis()).unwrap_or(u64::MAX))
}

fn validate_catalog_snapshot(expected_runtime: &str, value: &Value) -> Option<Value> {
    if value.get("runtime").and_then(Value::as_str) != Some(expected_runtime) {
        return None;
    }
    if value.pointer("/installation/kind").and_then(Value::as_str) != Some("available") {
        return None;
    }
    if !matches!(
        value
            .pointer("/authentication/kind")
            .and_then(Value::as_str),
        Some("authenticated" | "unknown" | "unsupported")
    ) {
        return None;
    }
    match value.pointer("/models/kind").and_then(Value::as_str) {
        Some("ok") => {
            value.pointer("/models/models").and_then(Value::as_array)?;
        }
        Some("unsupported") => {}
        _ => return None,
    }
    Some(value.clone())
}

fn validate_usage_limits_snapshot(value: &Value) -> Option<Value> {
    let ExternalUsageLimits::Ready { limits, .. } =
        serde_json::from_value::<ExternalUsageLimits>(value.clone()).ok()?
    else {
        return None;
    };
    if limits.iter().any(|limit| limit.validate().is_err()) {
        return None;
    }
    serde_json::to_value(ExternalUsageLimits::Ready {
        limits,
        refreshing: false,
    })
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_fingerprint(runtime: &str, mtime_secs: u64) -> ProbeFingerprint {
        ProbeFingerprint {
            runtime: runtime.into(),
            binary_path: format!("/usr/local/bin/{runtime}"),
            binary_mtime_secs: mtime_secs,
            binary_mtime_nanos: 0,
            binary_size: 4096,
            content_digest: Some("c".repeat(64)),
            config_digest: "a".repeat(64),
        }
    }

    #[test]
    fn validate_catalog_rejects_unhealthy_states_and_preserves_acp_fields() {
        let err_models = serde_json::json!({
            "runtime": "antigravity",
            "installation": {"kind": "available"},
            "authentication": {"kind": "unknown"},
            "models": {"kind": "error", "detail": "failed"}
        });
        assert!(validate_catalog_snapshot("antigravity", &err_models).is_none());

        let unauth = serde_json::json!({
            "runtime": "codex",
            "installation": {"kind": "available"},
            "authentication": {"kind": "unauthenticated"},
            "models": {"kind": "ok", "models": []}
        });
        assert!(validate_catalog_snapshot("codex", &unauth).is_none());

        let acp = serde_json::json!({
            "runtime": "custom-acp",
            "name": "Custom ACP",
            "protocolVersion": "ACP v2",
            "usageLimits": true,
            "installation": {"kind": "available", "version": "1.2.3"},
            "authentication": {"kind": "authenticated", "source": "acp"},
            "models": {
                "kind": "ok",
                "models": [
                    {"id": "m1", "displayName": "Model 1", "isDefault": true}
                ]
            }
        });
        let validated = validate_catalog_snapshot("custom-acp", &acp).expect("valid ACP catalog");
        assert_eq!(validated["models"]["models"][0]["isDefault"], true);
    }

    #[test]
    fn validate_usage_limits_uses_canonical_type_and_clears_refreshing() {
        assert!(
            validate_usage_limits_snapshot(&serde_json::json!({"kind": "unavailable"})).is_none()
        );
        assert!(
            validate_usage_limits_snapshot(&serde_json::json!({"kind": "unsupported"})).is_none()
        );
        let invalid = serde_json::json!({
            "kind": "ready",
            "limits": [{"kind": "window", "usedPercent": -1.0}]
        });
        assert!(validate_usage_limits_snapshot(&invalid).is_none());

        let valid = serde_json::json!({
            "kind": "ready",
            "refreshing": true,
            "limits": [
                {
                    "kind": "window",
                    "label": "Gemini",
                    "period": {"kind": "duration", "seconds": 18000},
                    "resetsAt": 1700000000u64,
                    "usedPercent": 25.0,
                    "models": ["Gemini 3 Pro"]
                }
            ]
        });
        let clean = validate_usage_limits_snapshot(&valid).expect("valid usage limits");
        assert_eq!(clean["kind"], "ready");
        assert!(clean.get("refreshing").is_none());
        assert_eq!(clean["limits"][0]["usedPercent"], 25.0);
    }

    #[tokio::test]
    async fn corrupt_json_and_wrong_root_id_fall_back_safely() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(CACHE_FILE_NAME), b"{corrupt json").unwrap();

        let cache = ProbeCache::new(dir.path().to_path_buf(), "root-1".into());
        let fp = test_fingerprint("antigravity", 100);
        assert!(cache.get_catalog(&fp).await.is_none());
        assert!(cache.get_usage_limits(&fp).await.is_none());

        let stop = CancellationToken::new();
        let snapshot = serde_json::json!({
            "runtime": "antigravity",
            "installation": {"kind": "available"},
            "authentication": {"kind": "unknown", "source": "agy models"},
            "models": {"kind": "ok", "models": [{"id": "m1", "displayName": "M1"}]}
        });
        cache.store_catalog(fp.clone(), &snapshot, &stop).await;

        let same_root = ProbeCache::new(dir.path().to_path_buf(), "root-1".into());
        assert_eq!(
            same_root.get_catalog(&fp).await.unwrap()["models"]["models"][0]["id"],
            "m1"
        );

        let mut upgraded = test_fingerprint("antigravity", 200);
        upgraded.binary_size += 1;
        assert_eq!(
            same_root.get_catalog(&upgraded).await.unwrap()["models"]["models"][0]["id"],
            "m1"
        );
        upgraded.config_digest = "b".repeat(64);
        assert!(same_root.get_catalog(&upgraded).await.is_none());

        let other_root = ProbeCache::new(dir.path().to_path_buf(), "root-2".into());
        assert!(other_root.get_catalog(&fp).await.is_none());
    }

    #[tokio::test]
    async fn cold_usage_requires_unchanged_executable_and_script_contents() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join(if cfg!(windows) {
            "stub-agy.exe"
        } else {
            "stub-agy"
        });
        let script = dir.path().join("run.sh");
        let modified = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let write = |path: &Path, bytes: &[u8]| {
            let mut file = fs::File::create(path).unwrap();
            file.write_all(bytes).unwrap();
            file.set_modified(modified).unwrap();
        };
        write(&bin, b"#!/bin/sh\necho upgraded-v2\n");
        write(&script, b"#!/bin/sh\necho upgraded-v2\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let cmd = NativeCommand {
            executable: bin.to_string_lossy().into_owned(),
            args: vec!["run.sh".into()],
            env: BTreeMap::new(),
        };
        let cwd = dir.path().to_str().unwrap();
        let runtime = ExternalRuntime::Native(NativeRuntime::Antigravity);
        let fingerprint = || compute_fingerprint(&runtime, "Antigravity", &cmd, cwd);
        let cache = || ProbeCache::new(dir.path().to_owned(), "root-1".into());
        let stop = CancellationToken::new();
        let usage = serde_json::json!({"kind": "ready", "limits": []});
        let catalog = serde_json::json!({
            "runtime": "antigravity",
            "installation": {"kind": "available"},
            "authentication": {"kind": "unknown"},
            "models": {"kind": "ok", "models": []}
        });
        cache()
            .store_catalog(fingerprint().await.unwrap(), &catalog, &stop)
            .await;
        let assert_rewrite = async |path: &Path, bytes: &[u8]| {
            let fp = fingerprint().await.unwrap();
            cache().store_usage_limits(fp, &usage, &stop).await;
            let unchanged = fingerprint().await.unwrap();
            assert_eq!(cache().get_usage_limits(&unchanged).await.unwrap(), usage);

            write(path, bytes);
            let changed = fingerprint().await.unwrap();
            assert_eq!(changed.binary_size, unchanged.binary_size);
            assert_eq!(changed.binary_mtime_secs, unchanged.binary_mtime_secs);
            assert_eq!(changed.binary_mtime_nanos, unchanged.binary_mtime_nanos);
            assert!(changed.content_digest.is_some());
            assert!(cache().get_usage_limits(&changed).await.is_none());
            assert_eq!(cache().get_catalog(&changed).await.unwrap(), catalog);
        };
        for path in [&bin, &script] {
            assert_rewrite(path, b"#!/bin/sh\necho upgraded-v3\n").await;
        }

        let mut multi_chunk = vec![0; FINGERPRINT_CHUNK_BYTES + 17];
        write(&bin, &multi_chunk);
        multi_chunk[FINGERPRINT_CHUNK_BYTES + 5] = 1;
        assert_rewrite(&bin, &multi_chunk).await;

        let mut large = vec![0; MAX_FINGERPRINT_BYTES as usize + 1];
        write(&bin, &large);
        for offset in [0, large.len() / 2, large.len() - 1] {
            large[offset] = 1;
            assert_rewrite(&bin, &large).await;
        }
    }

    #[tokio::test]
    async fn v1_without_content_digest_reuses_only_catalog_until_usage_is_refreshed() {
        let dir = tempfile::tempdir().unwrap();
        let cache = || ProbeCache::new(dir.path().to_owned(), "root-1".into());
        let fp = test_fingerprint("antigravity", 100);
        let mut legacy = serde_json::to_value(&fp).unwrap();
        legacy.as_object_mut().unwrap().remove("contentDigest");
        let mut stale_other = serde_json::to_value(test_fingerprint("codex", 100)).unwrap();
        stale_other.as_object_mut().unwrap().remove("contentDigest");
        let usage = serde_json::json!({"kind": "ready", "limits": []});
        let file = serde_json::json!({
            "version": 1, "rootId": "root-1",
            "catalog": [{"fingerprint": legacy, "cachedAtUnixMs": 1, "snapshot": {
                "runtime": "antigravity",
                "installation": {"kind": "available"},
                "authentication": {"kind": "unknown"},
                "models": {"kind": "unsupported"}
            }}],
            "usageLimits": [
                {"fingerprint": legacy, "cachedAtUnixMs": 1, "snapshot": usage},
                {"fingerprint": stale_other, "cachedAtUnixMs": 1, "snapshot": usage}
            ]
        });
        fs::write(cache().file_path(), file.to_string()).unwrap();
        let loaded = load_disk_file(&cache().file_path(), "root-1").unwrap();
        assert_eq!(loaded.catalog.len(), 1);
        assert!(loaded.usage_limits.is_empty());
        assert!(cache().get_catalog(&fp).await.is_some());
        assert!(cache().get_usage_limits(&fp).await.is_none());
        cache()
            .store_usage_limits(fp.clone(), &usage, &CancellationToken::new())
            .await;
        assert_eq!(cache().get_usage_limits(&fp).await.unwrap(), usage);
        let reloaded = load_disk_file(&cache().file_path(), "root-1").unwrap();
        assert_eq!(reloaded.usage_limits.len(), 1);
        assert_eq!(reloaded.usage_limits[0].fingerprint, fp);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unreadable_executable_keeps_fingerprint_without_content_digest() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("stub-agy");
        fs::write(&bin, b"#!/bin/sh\necho ok\n").unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o111)).unwrap();
        if fs::File::open(&bin).is_ok() {
            let _ = fs::set_permissions(&bin, fs::Permissions::from_mode(0o755));
            return;
        }

        let cmd = NativeCommand {
            executable: bin.to_string_lossy().into_owned(),
            args: Vec::new(),
            env: BTreeMap::new(),
        };
        let cwd = dir.path().to_str().unwrap();
        let runtime = ExternalRuntime::Native(NativeRuntime::Antigravity);
        let fp = compute_fingerprint(&runtime, "Antigravity", &cmd, cwd)
            .await
            .expect("fingerprint should degrade instead of failing");
        assert!(fp.content_digest.is_none());
        assert_eq!(fp.binary_size, 18);
        let _ = fs::set_permissions(&bin, fs::Permissions::from_mode(0o755));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn compute_fingerprint_tolerates_non_utf8_canonical_script_path() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("stub-agy");
        fs::write(&bin, b"#!/bin/sh\necho ok\n").unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();

        let non_utf8_dir = dir.path().join(OsString::from_vec(b"dir-\xff".to_vec()));
        fs::create_dir(&non_utf8_dir).unwrap();
        let target = non_utf8_dir.join("target.sh");
        fs::write(&target, b"#!/bin/sh\necho script\n").unwrap();
        let link = dir.path().join("run.sh");
        symlink(&target, &link).unwrap();

        let cmd = NativeCommand {
            executable: bin.to_string_lossy().into_owned(),
            args: vec!["run.sh".into()],
            env: BTreeMap::new(),
        };
        let cwd = dir.path().to_str().unwrap();
        let runtime = ExternalRuntime::Native(NativeRuntime::Antigravity);
        let fp = compute_fingerprint(&runtime, "Antigravity", &cmd, cwd)
            .await
            .expect("fingerprint for non-utf8 canonical script path");
        assert!(fp.content_digest.is_some());
    }

    #[tokio::test]
    async fn fingerprint_hashes_env_secrets_and_invalidates_on_binary_mtime_change() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("fake-agy");
        fs::write(&bin, b"#!/bin/sh\necho v1\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut env = BTreeMap::new();
        env.insert("SECRET_API_KEY".into(), "sk-super-secret-12345".into());
        let cmd = NativeCommand {
            executable: bin.to_string_lossy().into_owned(),
            args: Vec::new(),
            env,
        };
        let cwd = dir.path().to_string_lossy().into_owned();
        let runtime = ExternalRuntime::Native(NativeRuntime::Antigravity);

        let fp1 = compute_fingerprint(&runtime, "Antigravity", &cmd, &cwd)
            .await
            .expect("fingerprint");
        let serialized = serde_json::to_string(&fp1).unwrap();
        assert!(!serialized.contains("sk-super-secret-12345"));
        assert!(!serialized.contains("SECRET_API_KEY"));

        let file = OpenOptions::new().write(true).open(&bin).unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000))
            .unwrap();
        drop(file);
        let fp2 = compute_fingerprint(&runtime, "Antigravity", &cmd, &cwd)
            .await
            .expect("fingerprint after mtime bump");
        assert_ne!(fp1, fp2);
        assert_eq!(fp1.binary_size, fp2.binary_size);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn fingerprint_invalidates_when_unwrapped_cmd_shim_target_changes() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        let script = bin.join(r"node_modules\pkg\cli.js");
        fs::create_dir_all(script.parent().unwrap()).unwrap();
        fs::write(bin.join("node.exe"), b"node").unwrap();
        fs::write(&script, b"console.log('v1');\n").unwrap();
        fs::write(
            bin.join("codex.cmd"),
            "@ECHO off\r\nSET \"_prog=%~dp0\\node.exe\"\r\n\"%_prog%\" \"%~dp0\\node_modules\\pkg\\cli.js\" %*\r\n",
        )
        .unwrap();

        let cmd = NativeCommand {
            executable: "codex".into(),
            args: Vec::new(),
            env: BTreeMap::from([("PATH".into(), bin.to_string_lossy().into_owned())]),
        };
        let cwd = dir.path().to_string_lossy().into_owned();
        let runtime = ExternalRuntime::Native(NativeRuntime::Codex);

        let fp1 = compute_fingerprint(&runtime, "Codex", &cmd, &cwd)
            .await
            .expect("initial shim fingerprint");
        fs::write(&script, b"console.log('v2-updated');\n").unwrap();
        let fp2 = compute_fingerprint(&runtime, "Codex", &cmd, &cwd)
            .await
            .expect("updated shim fingerprint");
        assert_ne!(fp1.config_digest, fp2.config_digest);
    }
}
