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

//! On-demand voice runtime and model asset registry and manager.
//!
//! Manages downloadable voice assets (MIT Silero VAD weights, dynamically loaded
//! ONNX Runtime shared libraries, and future Apache-2.0 local ASR weights) inside
//! Maka's application data directory so no binary weights or inference runtimes
//! are bundled into Git or the main installer.
//!
//! Security and durability guarantees:
//! - Strict ASF Category A license allowlist on catalog entries (rejects GPL/AGPL)
//! - Path traversal and symlink escape protection on every read, install, and delete
//! - Streaming download into a unique `.staging/` tempfile with incremental SHA-256
//!   verification, byte ceiling enforcement, `sync_all()`, and atomic rename
//! - RAII cleanup on cancellation, stream failure, checksum mismatch, or drop

use super::is_loopback_url;
use futures_util::future::BoxFuture;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub const SILERO_VAD_V5_ASSET_ID: &str = "silero-vad-v5";
pub const SILERO_VAD_V5_RELATIVE_PATH: &str = "vad/silero-vad-v5/silero_vad.onnx";
pub const SILERO_VAD_V5_VERSION: &str = "5.1.2";
pub const SILERO_VAD_V5_LICENSE: &str = "MIT";
/// Pinned official `snakers4/silero-vad` v5.1.2 ONNX weights (MIT license).
pub const SILERO_VAD_V5_URL: &str = "https://raw.githubusercontent.com/snakers4/silero-vad/6478567951ae5c9979ad7b234185b5515f4be7a1/src/silero_vad/data/silero_vad.onnx";
pub const SILERO_VAD_V5_SHA256: &str =
    "2623a2953f6ff3d2c1e61740c6cdb7168133479b267dfef114a4a3cc5bdd788f";
pub const SILERO_VAD_V5_BYTES: u64 = 2_327_524;

pub const ONNX_RUNTIME_ASSET_ID: &str = "onnxruntime";

pub const STAGING_DIR_NAME: &str = ".staging";
pub const MAX_ASSET_ID_CHARS: usize = 64;
pub const MAX_RELATIVE_PATH_CHARS: usize = 256;
pub const MAX_VOICE_ASSET_BYTES: u64 = 4 * 1024 * 1024 * 1024; // 4 GiB hard ceiling
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_HTTP_REDIRECTS: usize = 5;
const STREAM_READ_BUFFER_BYTES: usize = 64 * 1024;

const ALLOWED_ASF_CATEGORY_A_LICENSES: &[&str] = &[
    "0BSD",
    "Apache-2.0",
    "Apache-2.0 WITH LLVM-exception",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "CC0-1.0",
    "ISC",
    "MIT",
    "MIT-0",
    "Unlicense",
    "Zlib",
];

/// Category of an on-demand local voice asset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceAssetKind {
    /// Neural voice activity detection weights (e.g. MIT Silero VAD v5).
    VadModel,
    /// Dynamically loaded ONNX Runtime shared library for the current platform.
    OnnxRuntime,
    /// Local speech recognition model weights (reserved for PR 3 backends).
    AsrModel,
}

/// Target platform tag for platform-specific runtimes or native weights.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetPlatform {
    MacosArm64,
    MacosX64,
    LinuxX64,
    LinuxArm64,
    WindowsX64,
}

impl AssetPlatform {
    /// Detect the current build target platform, if supported for desktop local voice runtimes.
    pub fn current() -> Option<Self> {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            Some(Self::MacosArm64)
        }
        #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
        {
            Some(Self::MacosX64)
        }
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            Some(Self::LinuxX64)
        }
        #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
        {
            Some(Self::LinuxArm64)
        }
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        {
            Some(Self::WindowsX64)
        }
        #[cfg(not(any(
            all(target_os = "macos", target_arch = "aarch64"),
            all(target_os = "macos", target_arch = "x86_64"),
            all(target_os = "linux", target_arch = "x86_64"),
            all(target_os = "linux", target_arch = "aarch64"),
            all(target_os = "windows", target_arch = "x86_64"),
        )))]
        {
            None
        }
    }

    /// Canonical dynamic library filename for ONNX Runtime on this platform.
    pub const fn onnxruntime_dylib_filename(self) -> &'static str {
        match self {
            Self::MacosArm64 | Self::MacosX64 => "libonnxruntime.dylib",
            Self::LinuxX64 | Self::LinuxArm64 => "libonnxruntime.so",
            Self::WindowsX64 => "onnxruntime.dll",
        }
    }
}

/// Canonical ONNX Runtime dynamic library filename for the host OS.
pub fn current_onnxruntime_dylib_filename() -> &'static str {
    AssetPlatform::current()
        .map(AssetPlatform::onnxruntime_dylib_filename)
        .unwrap_or("libonnxruntime.so")
}

/// Resolve Maka's default application data directory for on-demand voice assets.
///
/// Honors `MAKA_VOICE_ASSETS_DIR` when explicitly set; otherwise resolves under
/// the OS standard application data directory (`~/Library/Application Support/Maka/voice-assets`,
/// `$XDG_DATA_HOME/maka/voice-assets`, or `%LOCALAPPDATA%\Maka\voice-assets`).
pub fn default_voice_assets_dir() -> Option<PathBuf> {
    if let Some(override_dir) = std::env::var_os("MAKA_VOICE_ASSETS_DIR")
        && !override_dir.is_empty()
    {
        return Some(PathBuf::from(override_dir));
    }

    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|home| {
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("Maka")
                .join("voice-assets")
        })
    }

    #[cfg(target_os = "windows")]
    {
        std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("APPDATA"))
            .map(|dir| PathBuf::from(dir).join("Maka").join("voice-assets"))
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
            && !xdg.is_empty()
        {
            return Some(PathBuf::from(xdg).join("maka").join("voice-assets"));
        }
        std::env::var_os("HOME").map(|home| {
            PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("maka")
                .join("voice-assets")
        })
    }
}

/// Declarative manifest entry for an on-demand voice model or runtime.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceAssetSpec {
    pub id: String,
    pub kind: VoiceAssetKind,
    pub display_name: String,
    pub version: String,
    /// SPDX license identifier; must be ASF Category A permissive.
    pub license: String,
    /// Relative POSIX path under the voice assets root directory.
    pub relative_path: String,
    /// Download URL (must be `https://`, or loopback `http://` only when explicitly allowed).
    pub download_url: String,
    /// Lowercase 64-char hex SHA-256 digest of the expected file bytes.
    pub sha256: String,
    /// Exact expected byte length of the asset file.
    pub expected_bytes: u64,
    /// Optional platform constraint (`None` means platform-independent weights).
    pub platform: Option<AssetPlatform>,
}

impl VoiceAssetSpec {
    /// Validate manifest invariants fail-closed.
    pub fn validate(&self) -> Result<(), AssetError> {
        validate_asset_id(&self.id)?;
        if self.display_name.trim().is_empty()
            || self.display_name.chars().count() > 128
            || self.display_name.chars().any(char::is_control)
        {
            return Err(AssetError::InvalidSpec(
                "display_name must be 1..=128 non-control characters".into(),
            ));
        }
        if self.version.trim().is_empty()
            || self.version.chars().count() > 64
            || self.version.chars().any(char::is_control)
        {
            return Err(AssetError::InvalidSpec(
                "version must be 1..=64 non-control characters".into(),
            ));
        }
        if !ALLOWED_ASF_CATEGORY_A_LICENSES.contains(&self.license.as_str()) {
            return Err(AssetError::DisallowedLicense {
                asset_id: self.id.clone(),
                license: self.license.clone(),
            });
        }
        validate_relative_asset_path(&self.relative_path)?;
        validate_sha256_hex(&self.sha256)?;
        if self.expected_bytes == 0 || self.expected_bytes > MAX_VOICE_ASSET_BYTES {
            return Err(AssetError::InvalidSpec(format!(
                "expected_bytes must be between 1 and {MAX_VOICE_ASSET_BYTES}"
            )));
        }
        validate_download_url(&self.download_url, true)?;
        Ok(())
    }

    /// Built-in pinned MIT Silero VAD v5.1.2 asset descriptor.
    pub fn silero_vad_v5() -> Self {
        Self {
            id: SILERO_VAD_V5_ASSET_ID.into(),
            kind: VoiceAssetKind::VadModel,
            display_name: "Silero VAD v5".into(),
            version: SILERO_VAD_V5_VERSION.into(),
            license: SILERO_VAD_V5_LICENSE.into(),
            relative_path: SILERO_VAD_V5_RELATIVE_PATH.into(),
            download_url: SILERO_VAD_V5_URL.into(),
            sha256: SILERO_VAD_V5_SHA256.into(),
            expected_bytes: SILERO_VAD_V5_BYTES,
            platform: None,
        }
    }
}

/// Structured errors for the voice asset catalog and manager.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssetError {
    InvalidSpec(String),
    DisallowedLicense {
        asset_id: String,
        license: String,
    },
    UnknownAsset(String),
    UnsafePath(String),
    UntrustedUrl(String),
    AlreadyInProgress(String),
    Cancelled,
    SizeLimitExceeded {
        limit_bytes: u64,
        observed_bytes: u64,
    },
    SizeMismatch {
        expected_bytes: u64,
        actual_bytes: u64,
    },
    ChecksumMismatch {
        expected: String,
        actual: String,
    },
    DownloadFailed(String),
    Io(String),
}

impl AssetError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidSpec(_) => "voice_asset_invalid_spec",
            Self::DisallowedLicense { .. } => "voice_asset_disallowed_license",
            Self::UnknownAsset(_) => "voice_asset_unknown",
            Self::UnsafePath(_) => "voice_asset_unsafe_path",
            Self::UntrustedUrl(_) => "voice_asset_untrusted_url",
            Self::AlreadyInProgress(_) => "voice_asset_in_progress",
            Self::Cancelled => "voice_asset_cancelled",
            Self::SizeLimitExceeded { .. } => "voice_asset_size_limit_exceeded",
            Self::SizeMismatch { .. } => "voice_asset_size_mismatch",
            Self::ChecksumMismatch { .. } => "voice_asset_checksum_mismatch",
            Self::DownloadFailed(_) => "voice_asset_download_failed",
            Self::Io(_) => "voice_asset_io_error",
        }
    }
}

impl fmt::Display for AssetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSpec(msg)
            | Self::UnsafePath(msg)
            | Self::UntrustedUrl(msg)
            | Self::DownloadFailed(msg)
            | Self::Io(msg) => write!(f, "{msg}"),
            Self::DisallowedLicense { asset_id, license } => write!(
                f,
                "Voice asset '{asset_id}' declares disallowed license '{license}'"
            ),
            Self::UnknownAsset(id) => write!(f, "Unknown voice asset '{id}'"),
            Self::AlreadyInProgress(id) => {
                write!(f, "Voice asset '{id}' is already being installed")
            }
            Self::Cancelled => write!(f, "Voice asset download was cancelled"),
            Self::SizeLimitExceeded {
                limit_bytes,
                observed_bytes,
            } => write!(
                f,
                "Voice asset download exceeded size ceiling ({observed_bytes} > {limit_bytes} bytes)"
            ),
            Self::SizeMismatch {
                expected_bytes,
                actual_bytes,
            } => write!(
                f,
                "Voice asset size mismatch (expected {expected_bytes} bytes, got {actual_bytes} bytes)"
            ),
            Self::ChecksumMismatch { expected, actual } => write!(
                f,
                "Voice asset SHA-256 mismatch (expected {expected}, got {actual})"
            ),
        }
    }
}

impl std::error::Error for AssetError {}

/// Registry of validated on-demand voice assets.
#[derive(Clone, Debug, Default)]
pub struct VoiceAssetCatalog {
    specs: BTreeMap<String, VoiceAssetSpec>,
}

impl VoiceAssetCatalog {
    pub fn new() -> Self {
        Self::default()
    }

    /// Construct the default built-in catalog containing pinned MIT Silero VAD v5.
    pub fn builtin() -> Self {
        let mut catalog = Self::new();
        catalog
            .register(VoiceAssetSpec::silero_vad_v5())
            .expect("built-in Silero VAD v5 spec must be valid");
        catalog
    }

    /// Construct a catalog from an explicit list of specs, validating every entry fail-closed.
    pub fn from_specs(specs: impl IntoIterator<Item = VoiceAssetSpec>) -> Result<Self, AssetError> {
        let mut catalog = Self::new();
        for spec in specs {
            catalog.register(spec)?;
        }
        Ok(catalog)
    }

    /// Register or replace a validated asset specification.
    pub fn register(&mut self, spec: VoiceAssetSpec) -> Result<(), AssetError> {
        spec.validate()?;
        self.specs.insert(spec.id.clone(), spec);
        Ok(())
    }

    pub fn get(&self, asset_id: &str) -> Option<&VoiceAssetSpec> {
        self.specs.get(asset_id)
    }

    pub fn list(&self) -> Vec<&VoiceAssetSpec> {
        self.specs.values().collect()
    }

    pub fn by_kind(&self, kind: VoiceAssetKind) -> Vec<&VoiceAssetSpec> {
        self.specs
            .values()
            .filter(|spec| spec.kind == kind)
            .collect()
    }

    pub fn for_current_platform(&self) -> Vec<&VoiceAssetSpec> {
        let current = AssetPlatform::current();
        self.specs
            .values()
            .filter(|spec| spec.platform.is_none() || spec.platform == current)
            .collect()
    }
}

/// Phase reported in `DownloadProgress` callbacks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadPhase {
    Downloading,
    Verifying,
    Completed,
}

/// Incremental download progress notification emitted during `install()`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadProgress {
    pub asset_id: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub phase: DownloadPhase,
}

pub type ProgressCallback = Arc<dyn Fn(DownloadProgress) + Send + Sync>;

/// Result returned when an asset finishes atomic installation and verification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledAsset {
    pub asset_id: String,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub sha256: String,
}

/// Result of `verify()` on an installed asset.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetVerification {
    pub asset_id: String,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub sha256: String,
    pub valid: bool,
}

/// Current installation state reported by `status()`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AssetInstallStatus {
    NotInstalled,
    Installed {
        path: PathBuf,
        size_bytes: u64,
        verified: bool,
    },
    Corrupted {
        path: PathBuf,
        reason: String,
    },
}

/// Summary returned when removing an installed asset.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovedAsset {
    pub asset_id: String,
    pub existed: bool,
    pub freed_bytes: u64,
}

/// Per-asset disk usage entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledAssetUsage {
    pub asset_id: String,
    pub kind: VoiceAssetKind,
    pub path: PathBuf,
    pub size_bytes: u64,
}

/// Aggregate disk usage across installed assets and staging files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceAssetsDiskUsage {
    pub root_dir: PathBuf,
    pub total_bytes: u64,
    pub installed_bytes: u64,
    pub staging_bytes: u64,
    pub assets: Vec<InstalledAssetUsage>,
}

/// Streaming sink passed to `AssetSource` implementations.
///
/// Writes bytes into the staging tempfile while incrementally hashing SHA-256,
/// enforcing the byte ceiling, and reporting progress.
pub struct StagingWriter {
    asset_id: String,
    file: File,
    hasher: Sha256,
    written_bytes: u64,
    max_bytes: u64,
    expected_bytes: u64,
    on_progress: Option<ProgressCallback>,
}

impl StagingWriter {
    fn new(
        asset_id: String,
        file: File,
        expected_bytes: u64,
        on_progress: Option<ProgressCallback>,
    ) -> Self {
        Self {
            asset_id,
            file,
            hasher: Sha256::new(),
            written_bytes: 0,
            max_bytes: expected_bytes,
            expected_bytes,
            on_progress,
        }
    }

    /// Write a chunk into the staging file while enforcing the exact byte ceiling.
    pub fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), AssetError> {
        if chunk.is_empty() {
            return Ok(());
        }
        let next_bytes = self.written_bytes.saturating_add(chunk.len() as u64);
        if next_bytes > self.max_bytes {
            return Err(AssetError::SizeLimitExceeded {
                limit_bytes: self.max_bytes,
                observed_bytes: next_bytes,
            });
        }
        self.file
            .write_all(chunk)
            .map_err(|err| AssetError::Io(format!("Failed writing staging file: {err}")))?;
        self.hasher.update(chunk);
        self.written_bytes = next_bytes;
        self.emit_progress(DownloadPhase::Downloading);
        Ok(())
    }

    pub fn written_bytes(&self) -> u64 {
        self.written_bytes
    }

    fn emit_progress(&self, phase: DownloadPhase) {
        if let Some(cb) = &self.on_progress {
            cb(DownloadProgress {
                asset_id: self.asset_id.clone(),
                downloaded_bytes: self.written_bytes,
                total_bytes: self.expected_bytes,
                phase,
            });
        }
    }

    fn finish(self) -> Result<(u64, String), AssetError> {
        self.emit_progress(DownloadPhase::Verifying);
        self.file
            .sync_all()
            .map_err(|err| AssetError::Io(format!("Failed syncing staging file: {err}")))?;
        let digest = hex::encode(self.hasher.finalize());
        Ok((self.written_bytes, digest))
    }
}

/// Pluggable download transport for `VoiceAssetManager` (HTTP or offline local source).
pub trait AssetSource: Send + Sync {
    fn fetch<'a>(
        &'a self,
        spec: &'a VoiceAssetSpec,
        writer: StagingWriter,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<StagingWriter, AssetError>>;
}

/// Production HTTP/HTTPS asset downloader honoring `maka_network::Policy`.
#[derive(Clone)]
pub struct HttpAssetSource {
    network_policy: maka_network::Policy,
    allow_loopback_http: bool,
    connect_timeout: Duration,
    request_timeout: Duration,
}

impl HttpAssetSource {
    pub fn new(network_policy: maka_network::Policy) -> Self {
        Self {
            network_policy,
            allow_loopback_http: false,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            request_timeout: DEFAULT_DOWNLOAD_TIMEOUT,
        }
    }

    /// Construct an HTTP source that also permits plaintext loopback URLs (for local tests).
    pub fn with_loopback_allowed(network_policy: maka_network::Policy) -> Self {
        Self {
            allow_loopback_http: true,
            ..Self::new(network_policy)
        }
    }

    fn build_client(&self, url: &Url) -> Result<reqwest::Client, AssetError> {
        let is_loopback = is_loopback_url(url);
        let allow_loopback = self.allow_loopback_http;
        let redirect_policy = reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= MAX_HTTP_REDIRECTS {
                return attempt.error("Too many HTTP redirects while downloading voice asset");
            }
            if validate_download_url(attempt.url().as_str(), allow_loopback).is_err() {
                return attempt.error("Redirect target violates voice asset URL trust boundary");
            }
            attempt.follow()
        });

        let builder = if is_loopback {
            reqwest::Client::builder()
                .no_proxy()
                .retry(reqwest::retry::never())
                .connect_timeout(self.connect_timeout)
        } else {
            self.network_policy.client_builder()
        };

        builder
            .timeout(self.request_timeout)
            .redirect(redirect_policy)
            .build()
            .map_err(|err| AssetError::DownloadFailed(format!("HTTP client init failed: {err}")))
    }
}

impl AssetSource for HttpAssetSource {
    fn fetch<'a>(
        &'a self,
        spec: &'a VoiceAssetSpec,
        mut writer: StagingWriter,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<StagingWriter, AssetError>> {
        Box::pin(async move {
            let url = validate_download_url(&spec.download_url, self.allow_loopback_http)?;
            let client = self.build_client(&url)?;

            let mut response = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(AssetError::Cancelled),
                res = client.get(url).send() => res.map_err(|err| {
                    AssetError::DownloadFailed(format!("Voice asset HTTP request failed: {err}"))
                })?,
            };

            if !response.status().is_success() {
                return Err(AssetError::DownloadFailed(format!(
                    "Voice asset server returned HTTP {}",
                    response.status().as_u16()
                )));
            }

            if let Some(content_len) = response.content_length()
                && content_len > spec.expected_bytes
            {
                return Err(AssetError::SizeLimitExceeded {
                    limit_bytes: spec.expected_bytes,
                    observed_bytes: content_len,
                });
            }

            loop {
                let next_chunk = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(AssetError::Cancelled),
                    chunk = response.chunk() => chunk.map_err(|err| {
                        AssetError::DownloadFailed(format!("Voice asset stream error: {err}"))
                    })?,
                };
                let Some(bytes) = next_chunk else {
                    break;
                };
                if !bytes.is_empty() {
                    writer = tokio::task::spawn_blocking(move || {
                        writer.write_chunk(&bytes)?;
                        Ok::<_, AssetError>(writer)
                    })
                    .await
                    .map_err(|_| AssetError::Io("Asset staging write task panicked".into()))??;
                }
            }

            Ok(writer)
        })
    }
}

/// Offline filesystem-backed asset source (for unit tests and air-gapped mirrors).
#[derive(Clone, Debug)]
pub struct LocalFileAssetSource {
    mirror_root: PathBuf,
    chunk_bytes: usize,
}

impl LocalFileAssetSource {
    pub fn new(mirror_root: impl Into<PathBuf>) -> Self {
        Self {
            mirror_root: mirror_root.into(),
            chunk_bytes: STREAM_READ_BUFFER_BYTES,
        }
    }

    pub fn with_chunk_bytes(mut self, chunk_bytes: usize) -> Self {
        self.chunk_bytes = chunk_bytes.max(1);
        self
    }
}

impl AssetSource for LocalFileAssetSource {
    fn fetch<'a>(
        &'a self,
        spec: &'a VoiceAssetSpec,
        mut writer: StagingWriter,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<StagingWriter, AssetError>> {
        Box::pin(async move {
            validate_relative_asset_path(&spec.relative_path)?;
            let mirror_root = self.mirror_root.clone();
            let rel_path = spec.relative_path.clone();
            let chunk_bytes = self.chunk_bytes;

            let canonical_mirror = fs::canonicalize(&mirror_root).map_err(|err| {
                AssetError::DownloadFailed(format!("Mirror root unavailable: {err}"))
            })?;
            let source_path =
                ensure_descendant_without_symlinks(&canonical_mirror, &rel_path, true)?;
            let mut file = File::open(&source_path).map_err(|err| {
                AssetError::DownloadFailed(format!("Mirror asset unreadable: {err}"))
            })?;
            let mut buf = vec![0u8; chunk_bytes];

            loop {
                if cancel.is_cancelled() {
                    return Err(AssetError::Cancelled);
                }
                let read = file
                    .read(&mut buf)
                    .map_err(|err| AssetError::Io(format!("Mirror read failed: {err}")))?;
                if read == 0 {
                    break;
                }
                writer.write_chunk(&buf[..read])?;
                tokio::task::yield_now().await;
            }
            Ok(writer)
        })
    }
}

/// Manages installation, SHA-256 verification, status lookup, removal, and disk accounting
/// of on-demand voice assets under a single root directory.
pub struct VoiceAssetManager {
    root_dir: PathBuf,
    catalog: VoiceAssetCatalog,
    source: Arc<dyn AssetSource>,
    in_flight: Arc<Mutex<HashSet<String>>>,
}

impl VoiceAssetManager {
    pub fn new(
        root_dir: impl Into<PathBuf>,
        catalog: VoiceAssetCatalog,
        source: Arc<dyn AssetSource>,
    ) -> Self {
        Self {
            root_dir: root_dir.into(),
            catalog,
            source,
            in_flight: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    /// Construct a manager using the built-in catalog and production HTTP source.
    pub fn with_http(root_dir: impl Into<PathBuf>, network_policy: maka_network::Policy) -> Self {
        Self::new(
            root_dir,
            VoiceAssetCatalog::builtin(),
            Arc::new(HttpAssetSource::new(network_policy)),
        )
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn catalog(&self) -> &VoiceAssetCatalog {
        &self.catalog
    }

    /// Resolve the safe target path for a cataloged asset without performing network I/O.
    pub fn resolve_asset_path(&self, asset_id: &str) -> Result<PathBuf, AssetError> {
        let spec = self.spec(asset_id)?;
        let canonical_root = self.ensure_root_dir()?;
        ensure_descendant_without_symlinks(&canonical_root, &spec.relative_path, false)
    }

    /// Return the installed path of an asset if present and non-symlink, or `None` if absent.
    pub fn installed_path(&self, asset_id: &str) -> Result<Option<PathBuf>, AssetError> {
        let spec = self.spec(asset_id)?;
        if !self.root_dir.exists() {
            return Ok(None);
        }
        let canonical_root = fs::canonicalize(&self.root_dir)
            .map_err(|err| AssetError::Io(format!("Failed resolving asset root: {err}")))?;
        let path = ensure_descendant_without_symlinks(&canonical_root, &spec.relative_path, false)?;
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => Err(AssetError::UnsafePath(format!(
                "Refusing symlink at asset path for '{asset_id}'"
            ))),
            Ok(meta) if meta.is_file() => Ok(Some(path)),
            Ok(_) => Err(AssetError::UnsafePath(format!(
                "Asset path for '{asset_id}' is not a regular file"
            ))),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(AssetError::Io(format!("Failed inspecting asset: {err}"))),
        }
    }

    /// Download, verify SHA-256, and atomically install a cataloged asset.
    ///
    /// Guarantees zero leftover temporary files in `.staging/` on error, checksum
    /// mismatch, cancellation, or future drop.
    pub async fn install(
        &self,
        asset_id: &str,
        cancel: CancellationToken,
        on_progress: Option<ProgressCallback>,
    ) -> Result<InstalledAsset, AssetError> {
        let spec = self.spec(asset_id)?.clone();
        spec.validate()?;

        let _in_flight_guard = self.acquire_in_flight(&spec.id)?;
        let canonical_root = self.ensure_root_dir()?;
        let _ = ensure_descendant_without_symlinks(&canonical_root, &spec.relative_path, false)?;

        let staging_dir = canonical_root.join(STAGING_DIR_NAME);
        ensure_no_symlink_dir(&staging_dir)?;
        fs::create_dir_all(&staging_dir)
            .map_err(|err| AssetError::Io(format!("Failed creating staging dir: {err}")))?;

        let temp_name = format!("{}-{}.part", spec.id, Uuid::new_v4());
        let staging_path = staging_dir.join(temp_name);
        let temp_file = File::create(&staging_path)
            .map_err(|err| AssetError::Io(format!("Failed creating staging file: {err}")))?;
        let mut temp_guard = StagingTempGuard::new(staging_path.clone());

        let writer = StagingWriter::new(
            spec.id.clone(),
            temp_file,
            spec.expected_bytes,
            on_progress.clone(),
        );
        let writer = self.source.fetch(&spec, writer, cancel).await?;

        let (actual_bytes, actual_sha256) = tokio::task::spawn_blocking(move || writer.finish())
            .await
            .map_err(|_| AssetError::Io("Staging finalize task panicked".into()))??;

        if actual_bytes != spec.expected_bytes {
            return Err(AssetError::SizeMismatch {
                expected_bytes: spec.expected_bytes,
                actual_bytes,
            });
        }
        if actual_sha256 != spec.sha256 {
            return Err(AssetError::ChecksumMismatch {
                expected: spec.sha256.clone(),
                actual: actual_sha256,
            });
        }

        // Re-verify target directory chain right before atomic rename.
        let final_path =
            ensure_descendant_without_symlinks(&canonical_root, &spec.relative_path, false)?;
        if let Some(parent) = final_path.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                AssetError::Io(format!("Failed creating asset parent directory: {err}"))
            })?;
        }
        atomic_replace_file(&staging_path, &final_path)?;
        temp_guard.disarm();

        if let Some(cb) = &on_progress {
            cb(DownloadProgress {
                asset_id: spec.id.clone(),
                downloaded_bytes: actual_bytes,
                total_bytes: spec.expected_bytes,
                phase: DownloadPhase::Completed,
            });
        }

        Ok(InstalledAsset {
            asset_id: spec.id,
            path: final_path,
            size_bytes: actual_bytes,
            sha256: actual_sha256,
        })
    }

    /// Re-hash an installed asset on disk and check exact byte size and SHA-256 digest.
    pub fn verify(&self, asset_id: &str) -> Result<AssetVerification, AssetError> {
        let spec = self.spec(asset_id)?;
        let path = self
            .installed_path(asset_id)?
            .ok_or_else(|| AssetError::Io(format!("Voice asset '{asset_id}' is not installed")))?;
        let (size_bytes, sha256) =
            hash_file_streaming(&path, spec.expected_bytes.saturating_add(1))?;
        let valid = size_bytes == spec.expected_bytes && sha256 == spec.sha256;
        Ok(AssetVerification {
            asset_id: spec.id.clone(),
            path,
            size_bytes,
            sha256,
            valid,
        })
    }

    /// Inspect installation and integrity status of a cataloged asset.
    ///
    /// When `verify_checksum` is `true`, performs full streaming SHA-256 verification.
    pub fn status(
        &self,
        asset_id: &str,
        verify_checksum: bool,
    ) -> Result<AssetInstallStatus, AssetError> {
        let spec = self.spec(asset_id)?;
        let Some(path) = self.installed_path(asset_id)? else {
            return Ok(AssetInstallStatus::NotInstalled);
        };
        let meta = fs::symlink_metadata(&path)
            .map_err(|err| AssetError::Io(format!("Failed reading asset metadata: {err}")))?;
        let size_bytes = meta.len();
        if size_bytes != spec.expected_bytes {
            return Ok(AssetInstallStatus::Corrupted {
                path,
                reason: format!(
                    "Size mismatch: expected {} bytes, found {} bytes",
                    spec.expected_bytes, size_bytes
                ),
            });
        }
        if !verify_checksum {
            return Ok(AssetInstallStatus::Installed {
                path,
                size_bytes,
                verified: false,
            });
        }
        let verification = self.verify(asset_id)?;
        if verification.valid {
            Ok(AssetInstallStatus::Installed {
                path: verification.path,
                size_bytes: verification.size_bytes,
                verified: true,
            })
        } else {
            Ok(AssetInstallStatus::Corrupted {
                path: verification.path,
                reason: format!(
                    "SHA-256 mismatch: expected {}, found {}",
                    spec.sha256, verification.sha256
                ),
            })
        }
    }

    /// Remove an installed asset and prune empty intermediate subdirectories under `root_dir`.
    pub fn remove(&self, asset_id: &str) -> Result<RemovedAsset, AssetError> {
        let spec = self.spec(asset_id)?;
        let _in_flight_guard = self.acquire_in_flight(&spec.id)?;
        if !self.root_dir.exists() {
            return Ok(RemovedAsset {
                asset_id: spec.id.clone(),
                existed: false,
                freed_bytes: 0,
            });
        }
        let canonical_root = fs::canonicalize(&self.root_dir)
            .map_err(|err| AssetError::Io(format!("Failed resolving asset root: {err}")))?;
        let path = ensure_descendant_without_symlinks(&canonical_root, &spec.relative_path, false)?;
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(RemovedAsset {
                    asset_id: spec.id.clone(),
                    existed: false,
                    freed_bytes: 0,
                });
            }
            Err(err) => {
                return Err(AssetError::Io(format!(
                    "Failed inspecting asset before removal: {err}"
                )));
            }
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(AssetError::UnsafePath(format!(
                "Refusing to remove non-regular file for '{asset_id}'"
            )));
        }
        let freed_bytes = meta.len();
        fs::remove_file(&path)
            .map_err(|err| AssetError::Io(format!("Failed deleting asset file: {err}")))?;
        prune_empty_parents(&path, &canonical_root);
        Ok(RemovedAsset {
            asset_id: spec.id.clone(),
            existed: true,
            freed_bytes,
        })
    }

    /// Clean up any orphaned files inside `.staging/` and return reclaimed bytes.
    pub fn cleanup_staging(&self) -> Result<u64, AssetError> {
        if !self.root_dir.exists() {
            return Ok(0);
        }
        let canonical_root = fs::canonicalize(&self.root_dir)
            .map_err(|err| AssetError::Io(format!("Failed resolving asset root: {err}")))?;
        let staging_dir = canonical_root.join(STAGING_DIR_NAME);
        if !staging_dir.exists() {
            return Ok(0);
        }
        ensure_no_symlink_dir(&staging_dir)?;
        let mut reclaimed = 0u64;
        for entry in fs::read_dir(&staging_dir)
            .map_err(|err| AssetError::Io(format!("Failed listing staging dir: {err}")))?
        {
            let entry = entry
                .map_err(|err| AssetError::Io(format!("Failed reading staging entry: {err}")))?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path)
                .map_err(|err| AssetError::Io(format!("Failed stat staging entry: {err}")))?;
            if meta.is_file() && !meta.file_type().is_symlink() {
                reclaimed = reclaimed.saturating_add(meta.len());
                let _ = fs::remove_file(&path);
            }
        }
        Ok(reclaimed)
    }

    /// Report disk usage across all installed catalog assets and staging files.
    pub fn disk_usage(&self) -> Result<VoiceAssetsDiskUsage, AssetError> {
        let mut assets = Vec::new();
        let mut installed_bytes = 0u64;
        for spec in self.catalog.list() {
            if let Some(path) = self.installed_path(&spec.id)? {
                let size_bytes = fs::symlink_metadata(&path).map(|m| m.len()).unwrap_or(0);
                installed_bytes = installed_bytes.saturating_add(size_bytes);
                assets.push(InstalledAssetUsage {
                    asset_id: spec.id.clone(),
                    kind: spec.kind,
                    path,
                    size_bytes,
                });
            }
        }
        let staging_bytes = if self.root_dir.exists() {
            let staging_dir = self.root_dir.join(STAGING_DIR_NAME);
            if staging_dir.exists() && ensure_no_symlink_dir(&staging_dir).is_ok() {
                sum_regular_files_non_recursive(&staging_dir)
            } else {
                0
            }
        } else {
            0
        };
        Ok(VoiceAssetsDiskUsage {
            root_dir: self.root_dir.clone(),
            total_bytes: installed_bytes.saturating_add(staging_bytes),
            installed_bytes,
            staging_bytes,
            assets,
        })
    }

    fn spec(&self, asset_id: &str) -> Result<&VoiceAssetSpec, AssetError> {
        validate_asset_id(asset_id)?;
        self.catalog
            .get(asset_id)
            .ok_or_else(|| AssetError::UnknownAsset(asset_id.to_owned()))
    }

    fn ensure_root_dir(&self) -> Result<PathBuf, AssetError> {
        fs::create_dir_all(&self.root_dir)
            .map_err(|err| AssetError::Io(format!("Failed creating voice asset root: {err}")))?;
        fs::canonicalize(&self.root_dir)
            .map_err(|err| AssetError::Io(format!("Failed resolving voice asset root: {err}")))
    }

    fn acquire_in_flight(&self, asset_id: &str) -> Result<InFlightGuard, AssetError> {
        let mut guard = self
            .in_flight
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !guard.insert(asset_id.to_owned()) {
            return Err(AssetError::AlreadyInProgress(asset_id.to_owned()));
        }
        Ok(InFlightGuard {
            asset_id: asset_id.to_owned(),
            in_flight: Arc::clone(&self.in_flight),
        })
    }
}

struct InFlightGuard {
    asset_id: String,
    in_flight: Arc<Mutex<HashSet<String>>>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let mut guard = self
            .in_flight
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.remove(&self.asset_id);
    }
}

struct StagingTempGuard {
    path: PathBuf,
    armed: bool,
}

impl StagingTempGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for StagingTempGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Validate a voice asset identifier against injection and traversal characters.
pub fn validate_asset_id(asset_id: &str) -> Result<(), AssetError> {
    if asset_id.is_empty() || asset_id.len() > MAX_ASSET_ID_CHARS {
        return Err(AssetError::InvalidSpec(format!(
            "asset_id must be 1..={MAX_ASSET_ID_CHARS} ASCII characters"
        )));
    }
    if asset_id.starts_with('.') || asset_id.contains("..") {
        return Err(AssetError::UnsafePath(format!(
            "asset_id '{asset_id}' contains disallowed path sequence"
        )));
    }
    if !asset_id
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(AssetError::InvalidSpec(format!(
            "asset_id '{asset_id}' may only contain lowercase ASCII letters, digits, '.', '_', or '-'"
        )));
    }
    Ok(())
}

/// Validate that a relative POSIX path cannot traverse outside the voice asset root.
pub fn validate_relative_asset_path(relative_path: &str) -> Result<(), AssetError> {
    if relative_path.is_empty() || relative_path.len() > MAX_RELATIVE_PATH_CHARS {
        return Err(AssetError::UnsafePath(format!(
            "relative_path must be 1..={MAX_RELATIVE_PATH_CHARS} bytes"
        )));
    }
    if relative_path.contains('\0')
        || relative_path.chars().any(char::is_control)
        || relative_path.contains('\\')
        || relative_path.contains(':')
    {
        return Err(AssetError::UnsafePath(
            "relative_path contains forbidden path characters".into(),
        ));
    }
    let path = Path::new(relative_path);
    if path.is_absolute() {
        return Err(AssetError::UnsafePath(
            "relative_path must be relative".into(),
        ));
    }
    let mut components = path.components().peekable();
    let Some(first) = components.peek() else {
        return Err(AssetError::UnsafePath("relative_path is empty".into()));
    };
    if matches!(first, Component::Normal(seg) if *seg == STAGING_DIR_NAME) {
        return Err(AssetError::UnsafePath(
            "relative_path may not target internal staging directory".into(),
        ));
    }
    let mut normal_count = 0usize;
    for comp in components {
        match comp {
            Component::Normal(seg) if !seg.is_empty() => {
                normal_count += 1;
            }
            _ => {
                return Err(AssetError::UnsafePath(
                    "relative_path contains disallowed path component".into(),
                ));
            }
        }
    }
    if normal_count == 0 {
        return Err(AssetError::UnsafePath(
            "relative_path must contain at least one path segment".into(),
        ));
    }
    Ok(())
}

/// Validate a 64-character lowercase hexadecimal SHA-256 digest.
pub fn validate_sha256_hex(digest: &str) -> Result<(), AssetError> {
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(AssetError::InvalidSpec(
            "sha256 must be a 64-character lowercase hexadecimal digest".into(),
        ));
    }
    Ok(())
}

fn validate_download_url(raw: &str, allow_loopback_http: bool) -> Result<Url, AssetError> {
    let url = Url::parse(raw)
        .map_err(|_| AssetError::UntrustedUrl("Invalid voice asset download URL".into()))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(AssetError::UntrustedUrl(
            "Voice asset download URL must not embed credentials".into(),
        ));
    }
    match url.scheme() {
        "https" => Ok(url),
        "http" if allow_loopback_http && is_loopback_url(&url) => Ok(url),
        _ => Err(AssetError::UntrustedUrl(
            "Voice asset downloads require HTTPS (or authorized loopback HTTP in tests)".into(),
        )),
    }
}

fn ensure_no_symlink_dir(path: &Path) -> Result<(), AssetError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(AssetError::UnsafePath(format!(
            "Refusing symlink directory at {}",
            path.display()
        ))),
        Ok(meta) if !meta.is_dir() => Err(AssetError::UnsafePath(format!(
            "Expected directory at {}",
            path.display()
        ))),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(AssetError::Io(format!(
            "Failed inspecting directory: {err}"
        ))),
    }
}

fn ensure_descendant_without_symlinks(
    canonical_root: &Path,
    relative_path: &str,
    must_exist: bool,
) -> Result<PathBuf, AssetError> {
    validate_relative_asset_path(relative_path)?;
    let mut cursor = canonical_root.to_path_buf();
    for segment in relative_path.split('/') {
        cursor.push(segment);
        match fs::symlink_metadata(&cursor) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(AssetError::UnsafePath(format!(
                        "Refusing symlink along asset path '{}'",
                        relative_path
                    )));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if must_exist {
                    return Err(AssetError::DownloadFailed(format!(
                        "Source asset '{}' does not exist",
                        relative_path
                    )));
                }
            }
            Err(err) => {
                return Err(AssetError::Io(format!(
                    "Failed inspecting asset path component: {err}"
                )));
            }
        }
    }
    if !cursor.starts_with(canonical_root) {
        return Err(AssetError::UnsafePath(
            "Resolved asset path escapes root directory".into(),
        ));
    }
    Ok(cursor)
}

fn atomic_replace_file(staging_path: &Path, final_path: &Path) -> Result<(), AssetError> {
    match fs::rename(staging_path, final_path) {
        Ok(()) => Ok(()),
        Err(err) => {
            #[cfg(windows)]
            {
                if final_path.exists() {
                    fs::remove_file(final_path).map_err(|rm_err| {
                        AssetError::Io(format!("Failed replacing existing asset: {rm_err}"))
                    })?;
                    return fs::rename(staging_path, final_path).map_err(|ren_err| {
                        AssetError::Io(format!("Failed moving staged asset into place: {ren_err}"))
                    });
                }
            }
            Err(AssetError::Io(format!(
                "Failed moving staged asset into place: {err}"
            )))
        }
    }
}

fn hash_file_streaming(path: &Path, max_bytes: u64) -> Result<(u64, String), AssetError> {
    let mut file = File::open(path)
        .map_err(|err| AssetError::Io(format!("Failed opening asset for verification: {err}")))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; STREAM_READ_BUFFER_BYTES];
    let mut total = 0u64;
    loop {
        let read = file
            .read(&mut buf)
            .map_err(|err| AssetError::Io(format!("Failed reading asset: {err}")))?;
        if read == 0 {
            break;
        }
        total = total.saturating_add(read as u64);
        if total > max_bytes {
            return Err(AssetError::SizeLimitExceeded {
                limit_bytes: max_bytes,
                observed_bytes: total,
            });
        }
        hasher.update(&buf[..read]);
    }
    Ok((total, hex::encode(hasher.finalize())))
}

fn prune_empty_parents(file_path: &Path, root: &Path) {
    let mut current = file_path.parent();
    while let Some(dir) = current {
        if dir == root || !dir.starts_with(root) {
            break;
        }
        if fs::remove_dir(dir).is_err() {
            break;
        }
        current = dir.parent();
    }
}

fn sum_regular_files_non_recursive(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        if let Ok(meta) = fs::symlink_metadata(entry.path())
            && meta.is_file()
            && !meta.file_type().is_symlink()
        {
            total = total.saturating_add(meta.len());
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tempfile::TempDir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn sha256_hex(bytes: &[u8]) -> String {
        hex::encode(Sha256::digest(bytes))
    }

    fn test_spec(id: &str, rel_path: &str, url: String, payload: &[u8]) -> VoiceAssetSpec {
        VoiceAssetSpec {
            id: id.into(),
            kind: VoiceAssetKind::VadModel,
            display_name: "Test Voice Model".into(),
            version: "1.0.0".into(),
            license: "MIT".into(),
            relative_path: rel_path.into(),
            download_url: url,
            sha256: sha256_hex(payload),
            expected_bytes: payload.len() as u64,
            platform: None,
        }
    }

    #[test]
    fn builtin_catalog_and_spec_validation_enforce_license_and_path_boundaries() {
        let catalog = VoiceAssetCatalog::builtin();
        let silero = catalog
            .get(SILERO_VAD_V5_ASSET_ID)
            .expect("silero-vad-v5 must exist");
        assert_eq!(silero.license, "MIT");
        assert_eq!(silero.expected_bytes, SILERO_VAD_V5_BYTES);
        assert_eq!(silero.sha256, SILERO_VAD_V5_SHA256);

        // GPL / AGPL / non-Category-A licenses are rejected fail-closed.
        let mut gpl_spec = silero.clone();
        gpl_spec.id = "tinyasr-gpl".into();
        gpl_spec.license = "GPL-3.0-or-later".into();
        assert!(matches!(
            gpl_spec.validate().unwrap_err(),
            AssetError::DisallowedLicense { .. }
        ));

        // Path traversal, absolute paths, Windows separators, and .staging target are rejected.
        for bad_path in [
            "../escape.onnx",
            "vad/../../escape.onnx",
            "/etc/passwd",
            "vad\\model.onnx",
            ".staging/hijack.onnx",
            "C:/model.onnx",
            "",
        ] {
            assert!(
                validate_relative_asset_path(bad_path).is_err(),
                "path '{bad_path}' must be rejected"
            );
        }

        // Unsafe asset IDs are rejected.
        for bad_id in ["", "../evil", ".hidden", "UpperCase", "has/slash"] {
            assert!(
                validate_asset_id(bad_id).is_err(),
                "asset_id '{bad_id}' must be rejected"
            );
        }

        // Plaintext remote HTTP URLs are rejected; HTTPS is allowed.
        assert!(validate_download_url("http://example.com/model.onnx", false).is_err());
        assert!(validate_download_url("https://example.com/model.onnx", false).is_ok());
        assert!(validate_download_url("http://127.0.0.1:8080/model.onnx", false).is_err());
        assert!(validate_download_url("http://127.0.0.1:8080/model.onnx", true).is_ok());
    }

    #[tokio::test]
    async fn atomic_install_verify_disk_usage_and_remove_via_local_mirror() {
        let root = TempDir::new().unwrap();
        let mirror = TempDir::new().unwrap();
        let payload = b"synthetic-silero-vad-weights-payload-0123456789abcdef".repeat(64);
        let rel = "vad/silero-vad-v5/silero_vad.onnx";
        let mirror_file = mirror.path().join(rel);
        fs::create_dir_all(mirror_file.parent().unwrap()).unwrap();
        fs::write(&mirror_file, &payload).unwrap();

        let spec = test_spec(
            "test-vad",
            rel,
            "https://example.invalid/silero_vad.onnx".into(),
            &payload,
        );
        let catalog = VoiceAssetCatalog::from_specs([spec.clone()]).unwrap();
        let source = Arc::new(LocalFileAssetSource::new(mirror.path()).with_chunk_bytes(256));
        let manager = VoiceAssetManager::new(root.path(), catalog, source);

        assert_eq!(
            manager.status("test-vad", false).unwrap(),
            AssetInstallStatus::NotInstalled
        );
        assert_eq!(manager.disk_usage().unwrap().total_bytes, 0);

        let progress_events = Arc::new(Mutex::new(Vec::<DownloadProgress>::new()));
        let progress_capture = Arc::clone(&progress_events);
        let installed = manager
            .install(
                "test-vad",
                CancellationToken::new(),
                Some(Arc::new(move |p| {
                    progress_capture.lock().unwrap().push(p);
                })),
            )
            .await
            .unwrap();

        assert_eq!(installed.size_bytes, payload.len() as u64);
        assert_eq!(installed.sha256, spec.sha256);
        assert!(installed.path.exists());

        // Staging dir must have zero leftover temporary files.
        let usage = manager.disk_usage().unwrap();
        assert_eq!(usage.installed_bytes, payload.len() as u64);
        assert_eq!(usage.staging_bytes, 0);
        assert_eq!(usage.assets.len(), 1);

        let events = progress_events.lock().unwrap();
        assert!(events.iter().any(|p| p.phase == DownloadPhase::Downloading));
        assert!(events.iter().any(|p| p.phase == DownloadPhase::Verifying));
        assert_eq!(events.last().unwrap().phase, DownloadPhase::Completed);
        drop(events);

        // Full SHA-256 verification succeeds.
        assert!(manager.verify("test-vad").unwrap().valid);
        assert!(matches!(
            manager.status("test-vad", true).unwrap(),
            AssetInstallStatus::Installed { verified: true, .. }
        ));

        // Corrupting the file on disk is detected immediately by status/verify.
        let mut tampered = payload.clone();
        tampered[0] ^= 0xFF;
        fs::write(&installed.path, &tampered).unwrap();
        assert!(!manager.verify("test-vad").unwrap().valid);
        assert!(matches!(
            manager.status("test-vad", true).unwrap(),
            AssetInstallStatus::Corrupted { .. }
        ));

        // Removing deletes the file, prunes empty directories, and reclaims bytes.
        let removed = manager.remove("test-vad").unwrap();
        assert!(removed.existed);
        assert_eq!(removed.freed_bytes, payload.len() as u64);
        assert_eq!(
            manager.status("test-vad", false).unwrap(),
            AssetInstallStatus::NotInstalled
        );
        assert!(!root.path().join("vad").exists());
    }

    #[tokio::test]
    async fn checksum_mismatch_and_cancellation_leave_zero_staging_or_target_artifacts() {
        let root = TempDir::new().unwrap();
        let mirror = TempDir::new().unwrap();
        let real_bytes = vec![0x42u8; 4096];
        let rel = "vad/test/model.onnx";
        let mirror_file = mirror.path().join(rel);
        fs::create_dir_all(mirror_file.parent().unwrap()).unwrap();
        fs::write(&mirror_file, &real_bytes).unwrap();

        // 1. Wrong SHA-256 must fail closed and leave no target or staging file.
        let mut bad_spec = test_spec(
            "bad-sha",
            rel,
            "https://example.invalid/model.onnx".into(),
            &real_bytes,
        );
        bad_spec.sha256 = "0".repeat(64);

        let manager = VoiceAssetManager::new(
            root.path(),
            VoiceAssetCatalog::from_specs([bad_spec]).unwrap(),
            Arc::new(LocalFileAssetSource::new(mirror.path()).with_chunk_bytes(512)),
        );
        let err = manager
            .install("bad-sha", CancellationToken::new(), None)
            .await
            .unwrap_err();
        assert!(matches!(err, AssetError::ChecksumMismatch { .. }));
        assert_eq!(manager.installed_path("bad-sha").unwrap(), None);
        assert_eq!(manager.disk_usage().unwrap().staging_bytes, 0);

        // 2. Cancellation mid-download must leave zero staging or target files.
        let good_spec = test_spec(
            "cancel-mid",
            rel,
            "https://example.invalid/model.onnx".into(),
            &real_bytes,
        );
        let cancel = CancellationToken::new();
        let cancel_trigger = cancel.clone();
        let chunks_seen = Arc::new(AtomicUsize::new(0));
        let chunks_clone = Arc::clone(&chunks_seen);
        let manager2 = VoiceAssetManager::new(
            root.path(),
            VoiceAssetCatalog::from_specs([good_spec]).unwrap(),
            Arc::new(LocalFileAssetSource::new(mirror.path()).with_chunk_bytes(256)),
        );
        let err = manager2
            .install(
                "cancel-mid",
                cancel,
                Some(Arc::new(move |_| {
                    if chunks_clone.fetch_add(1, Ordering::SeqCst) == 1 {
                        cancel_trigger.cancel();
                    }
                })),
            )
            .await
            .unwrap_err();
        assert_eq!(err, AssetError::Cancelled);
        assert_eq!(manager2.installed_path("cancel-mid").unwrap(), None);
        assert_eq!(manager2.disk_usage().unwrap().staging_bytes, 0);
    }

    #[tokio::test]
    async fn http_loopback_source_downloads_atomically_and_rejects_oversized_response() {
        let payload = b"loopback-http-voice-asset-bytes!".repeat(32);
        let oversized = vec![0x99u8; payload.len() + 128];

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let good_body = payload.clone();
        let big_body = oversized.clone();
        let server = tokio::spawn(async move {
            for idx in 0..2 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut req_buf = vec![0u8; 2048];
                let _ = socket.read(&mut req_buf).await.unwrap();
                let body = if idx == 0 { &good_body } else { &big_body };
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                socket.write_all(header.as_bytes()).await.unwrap();
                socket.write_all(body).await.unwrap();
            }
        });

        let root = TempDir::new().unwrap();
        let url = format!("http://{addr}/silero_vad.onnx");
        let spec = test_spec("http-vad", "vad/http/model.onnx", url, &payload);
        let manager = VoiceAssetManager::new(
            root.path(),
            VoiceAssetCatalog::from_specs([spec]).unwrap(),
            Arc::new(HttpAssetSource::with_loopback_allowed(
                maka_network::Policy::default(),
            )),
        );

        let installed = manager
            .install("http-vad", CancellationToken::new(), None)
            .await
            .unwrap();
        assert_eq!(installed.size_bytes, payload.len() as u64);
        assert!(manager.verify("http-vad").unwrap().valid);

        // Second request serves oversized payload -> rejected immediately, existing valid asset preserved!
        let err = manager
            .install("http-vad", CancellationToken::new(), None)
            .await
            .unwrap_err();
        assert!(matches!(err, AssetError::SizeLimitExceeded { .. }));
        assert!(manager.verify("http-vad").unwrap().valid);
        assert_eq!(manager.disk_usage().unwrap().staging_bytes, 0);

        server.await.unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn symlink_escape_inside_asset_root_is_rejected_fail_closed() {
        let root = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let outside_file = outside.path().join("secret.bin");
        fs::write(&outside_file, b"secret").unwrap();

        let vad_dir = root.path().join("vad");
        fs::create_dir_all(&vad_dir).unwrap();
        std::os::unix::fs::symlink(outside.path(), vad_dir.join("escape")).unwrap();

        let spec = test_spec(
            "sym-test",
            "vad/escape/secret.bin",
            "https://example.invalid/secret.bin".into(),
            b"secret",
        );
        let manager = VoiceAssetManager::new(
            root.path(),
            VoiceAssetCatalog::from_specs([spec]).unwrap(),
            Arc::new(LocalFileAssetSource::new(outside.path())),
        );
        assert!(matches!(
            manager.installed_path("sym-test").unwrap_err(),
            AssetError::UnsafePath(_)
        ));
        assert!(matches!(
            manager.remove("sym-test").unwrap_err(),
            AssetError::UnsafePath(_)
        ));
    }

    #[tokio::test]
    async fn concurrent_install_rejected_truncated_payload_fails_and_cleanup_staging_reclaims() {
        struct SlowSource {
            bytes: Vec<u8>,
            started: Arc<tokio::sync::Notify>,
            release: Arc<tokio::sync::Notify>,
        }

        impl AssetSource for SlowSource {
            fn fetch<'a>(
                &'a self,
                _spec: &'a VoiceAssetSpec,
                mut writer: StagingWriter,
                cancel: CancellationToken,
            ) -> BoxFuture<'a, Result<StagingWriter, AssetError>> {
                Box::pin(async move {
                    self.started.notify_one();
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return Err(AssetError::Cancelled),
                        _ = self.release.notified() => {}
                    }
                    writer.write_chunk(&self.bytes)?;
                    Ok(writer)
                })
            }
        }

        let root = TempDir::new().unwrap();
        let payload = vec![0x77u8; 1024];
        let spec = test_spec(
            "concurrent-vad",
            "vad/concurrent/model.onnx",
            "https://example.invalid/model.onnx".into(),
            &payload,
        );
        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let manager = Arc::new(VoiceAssetManager::new(
            root.path(),
            VoiceAssetCatalog::from_specs([spec]).unwrap(),
            Arc::new(SlowSource {
                bytes: payload.clone(),
                started: Arc::clone(&started),
                release: Arc::clone(&release),
            }),
        ));

        let m1 = Arc::clone(&manager);
        let first = tokio::spawn(async move {
            m1.install("concurrent-vad", CancellationToken::new(), None)
                .await
        });
        started.notified().await;

        let dup_err = manager
            .install("concurrent-vad", CancellationToken::new(), None)
            .await
            .unwrap_err();
        assert_eq!(
            dup_err,
            AssetError::AlreadyInProgress("concurrent-vad".into())
        );

        release.notify_one();
        first.await.unwrap().unwrap();

        // Orphaned staging file is accounted in disk_usage and reclaimed by cleanup_staging().
        let orphan = root.path().join(STAGING_DIR_NAME).join("stale.part");
        fs::write(&orphan, vec![0u8; 512]).unwrap();
        assert_eq!(manager.disk_usage().unwrap().staging_bytes, 512);
        assert_eq!(manager.cleanup_staging().unwrap(), 512);
        assert_eq!(manager.disk_usage().unwrap().staging_bytes, 0);

        // Short/truncated mirror payload fails with SizeMismatch and leaves no target file.
        let root2 = TempDir::new().unwrap();
        let mirror2 = TempDir::new().unwrap();
        let rel = "vad/short/model.onnx";
        fs::create_dir_all(mirror2.path().join("vad/short")).unwrap();
        fs::write(mirror2.path().join(rel), b"too-short").unwrap();
        let short_spec = test_spec(
            "short-vad",
            rel,
            "https://example.invalid/short.onnx".into(),
            &payload,
        );
        let manager2 = VoiceAssetManager::new(
            root2.path(),
            VoiceAssetCatalog::from_specs([short_spec]).unwrap(),
            Arc::new(LocalFileAssetSource::new(mirror2.path())),
        );
        let err = manager2
            .install("short-vad", CancellationToken::new(), None)
            .await
            .unwrap_err();
        assert_eq!(
            err,
            AssetError::SizeMismatch {
                expected_bytes: 1024,
                actual_bytes: 9,
            }
        );
        assert_eq!(manager2.installed_path("short-vad").unwrap(), None);
        assert_eq!(manager2.disk_usage().unwrap().staging_bytes, 0);
    }
}
