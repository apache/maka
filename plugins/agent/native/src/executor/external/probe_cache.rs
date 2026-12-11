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
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const CACHE_FILE_NAME: &str = ".external-probe-cache-v1.json";
const CACHE_VERSION: u32 = 1;
const MAX_CATALOG_ENTRIES: usize = 32;
const MAX_USAGE_ENTRIES: usize = 32;
const MAX_CACHE_FILE_BYTES: usize = 2 * 1024 * 1024;
const MAX_MODELS_PER_RUNTIME: usize = 2048;
const MAX_LIMITS_PER_RUNTIME: usize = 256;
const MAX_TEXT_BYTES: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ProbeFingerprint {
    pub runtime: String,
    pub binary_path: String,
    pub binary_mtime_secs: u64,
    pub binary_mtime_nanos: u32,
    pub binary_size: u64,
    pub config_digest: String,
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
            .find(|entry| &entry.fingerprint == fingerprint)
            .map(|entry| entry.snapshot.clone())
    }

    pub(super) async fn get_usage_limits(&self, fingerprint: &ProbeFingerprint) -> Option<Value> {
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
        let Some(sanitized) = sanitize_catalog_snapshot(&fingerprint.runtime, snapshot) else {
            return;
        };
        self.store_entry(true, fingerprint, sanitized, stop).await;
    }

    pub(super) async fn store_usage_limits(
        &self,
        fingerprint: ProbeFingerprint,
        snapshot: &Value,
        stop: &CancellationToken,
    ) {
        let Some(sanitized) = sanitize_usage_limits_snapshot(snapshot) else {
            return;
        };
        self.store_entry(false, fingerprint, sanitized, stop).await;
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
            upsert_entry(&mut state.file.catalog, entry, MAX_CATALOG_ENTRIES);
        } else {
            upsert_entry(&mut state.file.usage_limits, entry, MAX_USAGE_ENTRIES);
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

pub(super) async fn compute_fingerprint(
    runtime: &ExternalRuntime,
    display_name: &str,
    command: &NativeCommand,
    cwd: &str,
) -> Option<ProbeFingerprint> {
    let runtime::Resolution::Native(resolved) = runtime::resolve(command, cwd).await else {
        return None;
    };
    let binary_path = tokio::fs::canonicalize(&resolved.executable)
        .await
        .unwrap_or(resolved.executable);
    let metadata = tokio::fs::metadata(&binary_path).await.ok()?;
    if !metadata.is_file() {
        return None;
    }
    let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    let entrypoint = script_entrypoint_fingerprint(command, cwd).await;

    // Hash command.env instead of storing it so configured credentials never touch disk.
    let digest_input = serde_json::to_vec(&(
        "maka.external-probe-config.v1",
        runtime.as_str(),
        display_name,
        cwd,
        &command.executable,
        &command.args,
        &command.env,
        &entrypoint,
    ))
    .ok()?;
    let config_digest = hex::encode(Sha256::digest(digest_input));

    Some(ProbeFingerprint {
        runtime: runtime.as_str().to_owned(),
        binary_path: binary_path.to_string_lossy().into_owned(),
        binary_mtime_secs: modified.as_secs(),
        binary_mtime_nanos: modified.subsec_nanos(),
        binary_size: metadata.len(),
        config_digest,
    })
}

async fn script_entrypoint_fingerprint(
    command: &NativeCommand,
    cwd: &str,
) -> Option<(String, u64, u64, u32)> {
    let first_arg = command.args.first()?;
    if first_arg.is_empty() || first_arg.starts_with('-') {
        return None;
    }
    let raw = Path::new(first_arg);
    let candidate = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        Path::new(cwd).join(raw)
    };
    let metadata = tokio::fs::metadata(&candidate).await.ok()?;
    if !metadata.is_file() {
        return None;
    }
    let canonical = tokio::fs::canonicalize(&candidate)
        .await
        .unwrap_or(candidate);
    let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some((
        canonical.to_string_lossy().into_owned(),
        metadata.len(),
        modified.as_secs(),
        modified.subsec_nanos(),
    ))
}

fn upsert_entry(entries: &mut Vec<PersistedEntry>, entry: PersistedEntry, max_entries: usize) {
    entries.retain(|existing| {
        !(existing.fingerprint.runtime == entry.fingerprint.runtime
            && existing.fingerprint.config_digest == entry.fingerprint.config_digest)
    });
    entries.push(entry);
    if entries.len() > max_entries {
        entries.sort_by_key(|item| item.cached_at_unix_ms);
        let overflow = entries.len() - max_entries;
        entries.drain(0..overflow);
    }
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
    let symlink_meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            tracing::debug!(%error, "External probe cache metadata unavailable");
            return None;
        }
    };
    if symlink_meta.file_type().is_symlink() || !symlink_meta.is_file() {
        tracing::warn!("Ignoring symlink or non-regular external probe cache file");
        return None;
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            tracing::debug!(%error, "Failed to open external probe cache");
            return None;
        }
    };
    let metadata = match file.metadata() {
        Ok(meta) => meta,
        Err(error) => {
            tracing::debug!(%error, "External probe cache fd metadata unavailable");
            return None;
        }
    };
    if !metadata.is_file() || metadata.len() > MAX_CACHE_FILE_BYTES as u64 {
        tracing::warn!("Ignoring oversized or non-regular external probe cache file");
        return None;
    }
    let mut bytes = Vec::new();
    if let Err(error) = file
        .take((MAX_CACHE_FILE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
    {
        tracing::debug!(%error, "Failed to read external probe cache");
        return None;
    }
    if bytes.len() > MAX_CACHE_FILE_BYTES {
        tracing::warn!("Ignoring external probe cache exceeding read cap");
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
        match sanitize_catalog_snapshot(&entry.fingerprint.runtime, &entry.snapshot) {
            Some(sanitized) => {
                entry.snapshot = sanitized;
                true
            }
            None => false,
        }
    });
    parsed.usage_limits.retain_mut(
        |entry| match sanitize_usage_limits_snapshot(&entry.snapshot) {
            Some(sanitized) => {
                entry.snapshot = sanitized;
                true
            }
            None => false,
        },
    );
    if parsed.catalog.len() > MAX_CATALOG_ENTRIES {
        parsed.catalog.sort_by_key(|item| item.cached_at_unix_ms);
        let overflow = parsed.catalog.len() - MAX_CATALOG_ENTRIES;
        parsed.catalog.drain(0..overflow);
    }
    if parsed.usage_limits.len() > MAX_USAGE_ENTRIES {
        parsed
            .usage_limits
            .sort_by_key(|item| item.cached_at_unix_ms);
        let overflow = parsed.usage_limits.len() - MAX_USAGE_ENTRIES;
        parsed.usage_limits.drain(0..overflow);
    }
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

const VALID_ALIAS_EFFORTS: &[&str] = &[
    "off", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
];

fn safe_text(value: Option<&Value>, max_bytes: usize) -> Option<String> {
    let raw = value?.as_str()?;
    if raw.len() > max_bytes || raw.chars().any(char::is_control) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.to_owned())
}

pub(super) fn sanitize_catalog_snapshot(expected_runtime: &str, value: &Value) -> Option<Value> {
    let obj = value.as_object()?;
    let runtime = obj.get("runtime")?.as_str()?;
    if runtime != expected_runtime {
        return None;
    }

    let inst_obj = obj.get("installation")?.as_object()?;
    if inst_obj.get("kind").and_then(Value::as_str) != Some("available") {
        return None;
    }
    let mut installation = serde_json::Map::new();
    installation.insert("kind".into(), Value::String("available".into()));
    if let Some(version) = safe_text(inst_obj.get("version"), MAX_TEXT_BYTES) {
        installation.insert("version".into(), Value::String(version));
    }

    let auth_obj = obj.get("authentication")?.as_object()?;
    let auth_kind = auth_obj.get("kind").and_then(Value::as_str)?;
    if !matches!(auth_kind, "authenticated" | "unknown" | "unsupported") {
        return None;
    }
    let mut authentication = serde_json::Map::new();
    authentication.insert("kind".into(), Value::String(auth_kind.into()));
    if let Some(source) = safe_text(auth_obj.get("source"), MAX_TEXT_BYTES) {
        authentication.insert("source".into(), Value::String(source));
    }

    let models_obj = obj.get("models")?.as_object()?;
    let models_kind = models_obj.get("kind").and_then(Value::as_str)?;
    let models = match models_kind {
        "ok" => {
            let items = models_obj.get("models")?.as_array()?;
            if items.len() > MAX_MODELS_PER_RUNTIME {
                return None;
            }
            let mut clean_items = Vec::with_capacity(items.len());
            for item in items {
                let item_obj = item.as_object()?;
                let id = safe_text(item_obj.get("id"), MAX_TEXT_BYTES)?;
                let mut clean = serde_json::Map::new();
                clean.insert("id".into(), Value::String(id));
                if let Some(display_name) = safe_text(item_obj.get("displayName"), MAX_TEXT_BYTES) {
                    clean.insert("displayName".into(), Value::String(display_name));
                }
                if let Some(levels) = item_obj.get("effortLevels").and_then(Value::as_array) {
                    let clean_levels: Vec<Value> = levels
                        .iter()
                        .filter_map(|lvl| safe_text(Some(lvl), 64).map(Value::String))
                        .take(16)
                        .collect();
                    clean.insert("effortLevels".into(), Value::Array(clean_levels));
                }
                if let Some(default_effort) = safe_text(item_obj.get("defaultEffort"), 64) {
                    clean.insert("defaultEffort".into(), Value::String(default_effort));
                }
                if let Some(aliases) = item_obj.get("aliases").and_then(Value::as_array) {
                    let mut clean_aliases = Vec::new();
                    for alias in aliases.iter().take(16) {
                        let Some(alias_obj) = alias.as_object() else {
                            continue;
                        };
                        if let (Some(alias_id), Some(effort)) = (
                            safe_text(alias_obj.get("id"), MAX_TEXT_BYTES),
                            safe_text(alias_obj.get("effort"), 64),
                        ) && VALID_ALIAS_EFFORTS.contains(&effort.as_str())
                            && maka_agent_facts::executor::Effort::try_from(effort.clone()).is_ok()
                        {
                            clean_aliases
                                .push(serde_json::json!({"id": alias_id, "effort": effort}));
                        }
                    }
                    if !clean_aliases.is_empty() {
                        clean.insert("aliases".into(), Value::Array(clean_aliases));
                    }
                }
                clean_items.push(Value::Object(clean));
            }
            serde_json::json!({"kind": "ok", "models": clean_items})
        }
        "unsupported" => {
            let mut clean = serde_json::Map::new();
            clean.insert("kind".into(), Value::String("unsupported".into()));
            if let Some(detail) = safe_text(models_obj.get("detail"), MAX_TEXT_BYTES) {
                clean.insert("detail".into(), Value::String(detail));
            }
            Value::Object(clean)
        }
        _ => return None,
    };

    let mut out = serde_json::Map::new();
    out.insert("runtime".into(), Value::String(runtime.into()));
    if let Some(name) = safe_text(obj.get("name"), MAX_TEXT_BYTES) {
        out.insert("name".into(), Value::String(name));
    }
    if let Some(protocol) = safe_text(obj.get("protocolVersion"), 64) {
        out.insert("protocolVersion".into(), Value::String(protocol));
    }
    if let Some(usage_limits) = obj.get("usageLimits").and_then(Value::as_bool) {
        out.insert("usageLimits".into(), Value::Bool(usage_limits));
    }
    out.insert("installation".into(), Value::Object(installation));
    out.insert("authentication".into(), Value::Object(authentication));
    out.insert("models".into(), models);
    Some(Value::Object(out))
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum SanitizedUsagePeriod {
    Duration { seconds: u32 },
    Monthly,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SanitizedUsageQuantity {
    used: f64,
    limit: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    unit: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum SanitizedUsageLimit {
    Window {
        #[serde(skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        period: Option<SanitizedUsagePeriod>,
        #[serde(skip_serializing_if = "Option::is_none")]
        resets_at: Option<u64>,
        used_percent: f64,
        #[serde(skip_serializing_if = "Option::is_none")]
        quantity: Option<SanitizedUsageQuantity>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        models: Vec<String>,
    },
    Balance {
        #[serde(skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        amount: f64,
        #[serde(skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
    },
    Unlimited {
        #[serde(skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
    Disabled {
        label: String,
        period: SanitizedUsagePeriod,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum SanitizedUsageLimits {
    Ready { limits: Vec<SanitizedUsageLimit> },
}

fn valid_optional_text(text: Option<&str>) -> bool {
    text.is_none_or(|s| {
        s.len() <= MAX_TEXT_BYTES && !s.trim().is_empty() && !s.chars().any(char::is_control)
    })
}

pub(super) fn sanitize_usage_limits_snapshot(value: &Value) -> Option<Value> {
    let parsed: SanitizedUsageLimits = serde_json::from_value(value.clone()).ok()?;
    let SanitizedUsageLimits::Ready { ref limits } = parsed;
    if limits.len() > MAX_LIMITS_PER_RUNTIME {
        return None;
    }
    for limit in limits {
        let valid = match limit {
            SanitizedUsageLimit::Window {
                label,
                used_percent,
                quantity,
                models,
                ..
            } => {
                valid_optional_text(label.as_deref())
                    && used_percent.is_finite()
                    && *used_percent >= 0.0
                    && quantity.as_ref().is_none_or(|q| {
                        q.used.is_finite()
                            && q.used >= 0.0
                            && q.limit.is_finite()
                            && q.limit >= 0.0
                            && valid_optional_text(q.unit.as_deref())
                    })
                    && models.len() <= MAX_MODELS_PER_RUNTIME
                    && models.iter().all(|m| valid_optional_text(Some(m.as_str())))
            }
            SanitizedUsageLimit::Balance {
                label,
                amount,
                unit,
            } => {
                valid_optional_text(label.as_deref())
                    && amount.is_finite()
                    && valid_optional_text(unit.as_deref())
            }
            SanitizedUsageLimit::Unlimited { label } => valid_optional_text(label.as_deref()),
            SanitizedUsageLimit::Disabled { label, .. } => valid_optional_text(Some(label)),
        };
        if !valid {
            return None;
        }
    }
    serde_json::to_value(&parsed).ok()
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
            config_digest: "a".repeat(64),
        }
    }

    #[test]
    fn sanitize_catalog_rejects_errors_unauthenticated_and_strips_extra_fields() {
        let err_models = serde_json::json!({
            "runtime": "antigravity",
            "installation": {"kind": "available"},
            "authentication": {"kind": "unknown"},
            "models": {"kind": "error", "detail": "secret token leaked"}
        });
        assert!(sanitize_catalog_snapshot("antigravity", &err_models).is_none());

        let unauth = serde_json::json!({
            "runtime": "codex",
            "installation": {"kind": "available"},
            "authentication": {"kind": "unauthenticated", "detail": "login required"},
            "models": {"kind": "ok", "models": []}
        });
        assert!(sanitize_catalog_snapshot("codex", &unauth).is_none());

        let not_found = serde_json::json!({
            "runtime": "antigravity",
            "installation": {"kind": "not_found"},
            "authentication": {"kind": "unknown"},
            "models": {"kind": "unavailable"}
        });
        assert!(sanitize_catalog_snapshot("antigravity", &not_found).is_none());

        let with_extra = serde_json::json!({
            "runtime": "antigravity",
            "secretToken": "should-never-be-cached",
            "installation": {"kind": "available", "extra": "drop"},
            "authentication": {"kind": "authenticated", "source": "agy models", "detail": "raw bearer xyz"},
            "models": {
                "kind": "ok",
                "models": [
                    {
                        "id": "gemini-3-pro",
                        "displayName": "Gemini 3 Pro",
                        "effortLevels": ["low", "high"],
                        "defaultEffort": "high",
                        "apiKey": "must-drop"
                    }
                ]
            }
        });
        let clean = sanitize_catalog_snapshot("antigravity", &with_extra).expect("valid snapshot");
        let serialized = serde_json::to_string(&clean).unwrap();
        assert!(!serialized.contains("secretToken"));
        assert!(!serialized.contains("raw bearer"));
        assert!(!serialized.contains("apiKey"));
        assert!(!serialized.contains("must-drop"));
        assert_eq!(clean["models"]["models"][0]["id"], "gemini-3-pro");
    }

    #[test]
    fn sanitize_usage_limits_rejects_non_ready_and_extra_fields() {
        assert!(
            sanitize_usage_limits_snapshot(&serde_json::json!({"kind": "unavailable"})).is_none()
        );
        assert!(
            sanitize_usage_limits_snapshot(&serde_json::json!({"kind": "unsupported"})).is_none()
        );
        assert!(
            sanitize_usage_limits_snapshot(&serde_json::json!({
                "kind": "ready",
                "token": "secret",
                "limits": []
            }))
            .is_none()
        );

        let valid = serde_json::json!({
            "kind": "ready",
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
        let clean = sanitize_usage_limits_snapshot(&valid).expect("valid usage limits");
        assert_eq!(clean["kind"], "ready");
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

        let other_root = ProbeCache::new(dir.path().to_path_buf(), "root-2".into());
        assert!(other_root.get_catalog(&fp).await.is_none());
    }

    #[tokio::test]
    async fn fingerprint_does_not_leak_env_secrets_and_invalidates_on_binary_change() {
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

        fs::write(&bin, b"#!/bin/sh\necho version-two-longer\n").unwrap();
        let fp2 = compute_fingerprint(&runtime, "Antigravity", &cmd, &cwd)
            .await
            .expect("fingerprint after update");
        assert_ne!(fp1, fp2);

        // Same-size mtime-only change must also invalidate the fingerprint.
        let file = OpenOptions::new().write(true).open(&bin).unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000))
            .unwrap();
        drop(file);
        let fp3 = compute_fingerprint(&runtime, "Antigravity", &cmd, &cwd)
            .await
            .expect("fingerprint after mtime bump");
        assert_ne!(fp2, fp3);
        assert_eq!(fp2.binary_size, fp3.binary_size);
    }

    #[tokio::test]
    async fn concurrent_atomic_writes_and_entry_cap_preserve_valid_cache() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Arc::new(ProbeCache::new(dir.path().to_path_buf(), "root-cap".into()));
        let stop = CancellationToken::new();

        let mut handles = Vec::new();
        for idx in 0..(MAX_CATALOG_ENTRIES + 8) {
            let cache = cache.clone();
            let stop = stop.clone();
            handles.push(tokio::spawn(async move {
                let mut fp = test_fingerprint("antigravity", 100 + idx as u64);
                fp.config_digest = format!("{idx:064x}");
                let snap = serde_json::json!({
                    "runtime": "antigravity",
                    "installation": {"kind": "available"},
                    "authentication": {"kind": "unknown"},
                    "models": {"kind": "ok", "models": [{"id": format!("m-{idx}")}]}
                });
                cache.store_catalog(fp, &snap, &stop).await;
            }));
        }
        for handle in handles {
            handle.await.unwrap();
        }

        let raw = fs::read(cache.file_path()).unwrap();
        let parsed: PersistedProbeFile = serde_json::from_slice(&raw).unwrap();
        assert_eq!(parsed.catalog.len(), MAX_CATALOG_ENTRIES);
        assert!(raw.len() <= MAX_CACHE_FILE_BYTES);
    }

    #[test]
    fn sanitize_drops_invalid_alias_efforts_and_rejects_oversized_whitespace_text() {
        let catalog = serde_json::json!({
            "runtime": "antigravity",
            "installation": {"kind": "available"},
            "authentication": {"kind": "unknown"},
            "models": {
                "kind": "ok",
                "models": [
                    {
                        "id": "gemini-3-pro",
                        "aliases": [
                            {"id": "gemini-3-pro-high", "effort": "high"},
                            {"id": "gemini-3-pro-bogus", "effort": "bogus-effort"}
                        ]
                    }
                ]
            }
        });
        let clean = sanitize_catalog_snapshot("antigravity", &catalog).expect("valid catalog");
        let aliases = clean["models"]["models"][0]["aliases"].as_array().unwrap();
        assert_eq!(aliases.len(), 1);
        assert_eq!(aliases[0]["effort"], "high");

        let padded_label = format!("{}{}", " ".repeat(MAX_TEXT_BYTES), "Gemini");
        let oversized_usage = serde_json::json!({
            "kind": "ready",
            "limits": [
                {
                    "kind": "unlimited",
                    "label": padded_label
                }
            ]
        });
        assert!(sanitize_usage_limits_snapshot(&oversized_usage).is_none());
    }

    #[tokio::test]
    async fn load_disk_file_rejects_symlinks_and_oversized_files() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ProbeCache::new(dir.path().to_path_buf(), "root-sec".into());
        let fp = test_fingerprint("antigravity", 200);
        let stop = CancellationToken::new();
        let snap = serde_json::json!({
            "runtime": "antigravity",
            "installation": {"kind": "available"},
            "authentication": {"kind": "unknown"},
            "models": {"kind": "ok", "models": [{"id": "m1"}]}
        });
        cache.store_catalog(fp.clone(), &snap, &stop).await;

        #[cfg(unix)]
        {
            let real_copy = dir.path().join("real-cache.json");
            fs::rename(cache.file_path(), &real_copy).unwrap();
            std::os::unix::fs::symlink(&real_copy, cache.file_path()).unwrap();
            let symlink_reader = ProbeCache::new(dir.path().to_path_buf(), "root-sec".into());
            assert!(symlink_reader.get_catalog(&fp).await.is_none());
            fs::remove_file(cache.file_path()).unwrap();
        }

        fs::write(cache.file_path(), vec![b' '; MAX_CACHE_FILE_BYTES + 16]).unwrap();
        let oversized_reader = ProbeCache::new(dir.path().to_path_buf(), "root-sec".into());
        assert!(oversized_reader.get_catalog(&fp).await.is_none());
    }
}
