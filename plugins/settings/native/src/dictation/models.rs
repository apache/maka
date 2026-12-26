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

use super::catalog::{
    CuratedModelSpec, DEFAULT_MIRRORS, ModelFileSpec, curated_models, find_curated_model,
    is_safe_download_redirect_url, resolve_file_url, resolve_file_url_unrestricted,
    validate_model_id, validate_relative_file_path,
};
use super::sidecar::SidecarManager;
use futures_util::StreamExt;
use maka_agent_facts::configuration::policy::DictationAudioDestination;
use reqwest::StatusCode;
use reqwest::header::{CONTENT_RANGE, RANGE};
use reqwest::redirect::Policy as RedirectPolicy;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::fs::OpenOptions;
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

const VERIFIED_MANIFEST_FILE: &str = "manifest.verified.json";
const STAGING_DIR_NAME: &str = ".staging";
const DOWNLOAD_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_RESPONSE_HEADER_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_DOWNLOAD_REDIRECTS: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "SettingsManagedLocalModelPhase")]
pub enum ManagedLocalModelPhase {
    NotInstalled,
    Downloading,
    Verifying,
    Installed,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsManagedLocalModelStatus")]
pub struct ManagedLocalModelStatus {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub languages: String,
    pub total_bytes: u64,
    pub downloaded_bytes: u64,
    pub phase: ManagedLocalModelPhase,
    pub resumable: bool,
    pub error: Option<String>,
    pub active: bool,
    pub audio_destination: DictationAudioDestination,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VerifiedManifestFile {
    path: String,
    size: u64,
    sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VerifiedManifest {
    model_id: String,
    repo: String,
    revision: String,
    files: Vec<VerifiedManifestFile>,
    verified_at_unix_ms: u64,
}

#[derive(Clone, Debug)]
struct RuntimeModelState {
    phase: ManagedLocalModelPhase,
    downloaded_bytes: u64,
    error: Option<String>,
    generation: u64,
}

struct ActiveJob {
    generation: u64,
    cancel: CancellationToken,
    done: watch::Receiver<bool>,
}

struct ManagerInner {
    states: BTreeMap<String, RuntimeModelState>,
    jobs: BTreeMap<String, ActiveJob>,
    deleting: BTreeSet<String>,
    next_generation: u64,
}

struct DeletingGuard {
    inner: Arc<Mutex<ManagerInner>>,
    model_id: String,
}

impl Drop for DeletingGuard {
    fn drop(&mut self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.deleting.remove(&self.model_id);
    }
}

#[derive(Clone)]
pub struct ManagedModelManager {
    models_root: PathBuf,
    catalog: Arc<Vec<CuratedModelSpec>>,
    mirrors: Arc<Vec<String>>,
    strict_mirror_policy: bool,
    header_timeout: Duration,
    stream_idle_timeout: Duration,
    client: reqwest::Client,
    inner: Arc<Mutex<ManagerInner>>,
}

fn build_download_client(strict_redirect_policy: bool) -> reqwest::Client {
    let redirect = if strict_redirect_policy {
        RedirectPolicy::custom(|attempt| {
            if attempt.previous().len() >= MAX_DOWNLOAD_REDIRECTS {
                attempt.error("Too many download redirects")
            } else if !is_safe_download_redirect_url(attempt.url()) {
                attempt.error("Blocked unsafe download redirect target")
            } else {
                attempt.follow()
            }
        })
    } else {
        RedirectPolicy::limited(MAX_DOWNLOAD_REDIRECTS)
    };
    reqwest::Client::builder()
        .connect_timeout(DOWNLOAD_CONNECT_TIMEOUT)
        .redirect(redirect)
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

impl ManagedModelManager {
    pub fn new(models_root: PathBuf) -> Self {
        Self::build(
            models_root,
            curated_models(),
            DEFAULT_MIRRORS.iter().map(|s| (*s).to_owned()).collect(),
            true,
            DOWNLOAD_RESPONSE_HEADER_TIMEOUT,
            DOWNLOAD_STREAM_IDLE_TIMEOUT,
        )
    }

    pub fn with_catalog_and_mirrors(
        models_root: PathBuf,
        catalog: Vec<CuratedModelSpec>,
        mirrors: Vec<String>,
    ) -> Self {
        Self::build(
            models_root,
            catalog,
            mirrors,
            false,
            DOWNLOAD_RESPONSE_HEADER_TIMEOUT,
            DOWNLOAD_STREAM_IDLE_TIMEOUT,
        )
    }

    pub fn with_timeouts(
        mut self,
        header_timeout: Duration,
        stream_idle_timeout: Duration,
    ) -> Self {
        self.header_timeout = header_timeout;
        self.stream_idle_timeout = stream_idle_timeout;
        self
    }

    fn build(
        models_root: PathBuf,
        catalog: Vec<CuratedModelSpec>,
        mirrors: Vec<String>,
        strict_mirror_policy: bool,
        header_timeout: Duration,
        stream_idle_timeout: Duration,
    ) -> Self {
        let client = build_download_client(strict_mirror_policy);
        Self {
            models_root,
            catalog: Arc::new(catalog),
            mirrors: Arc::new(mirrors),
            strict_mirror_policy,
            header_timeout,
            stream_idle_timeout,
            client,
            inner: Arc::new(Mutex::new(ManagerInner {
                states: BTreeMap::new(),
                jobs: BTreeMap::new(),
                deleting: BTreeSet::new(),
                next_generation: 0,
            })),
        }
    }

    pub fn models_root(&self) -> &Path {
        &self.models_root
    }

    pub fn catalog(&self) -> &[CuratedModelSpec] {
        &self.catalog
    }

    pub fn find_spec(&self, model_id: &str) -> Option<&CuratedModelSpec> {
        find_curated_model(&self.catalog, model_id)
    }

    pub fn model_dir(&self, model_id: &str) -> Result<PathBuf, String> {
        validate_model_id(model_id)?;
        Ok(self.models_root.join(model_id))
    }

    pub fn installed_model_dir(&self, model_id: &str) -> Option<PathBuf> {
        let spec = self.find_spec(model_id)?;
        let dir = self.model_dir(model_id).ok()?;
        is_verified_installed(&dir, spec).then_some(dir)
    }

    pub fn statuses(&self, active_model_id: Option<&str>) -> Vec<ManagedLocalModelStatus> {
        let states = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.states.clone()
        };
        self.catalog
            .iter()
            .map(|spec| self.status_for_spec(spec, states.get(&spec.id), active_model_id))
            .collect()
    }

    pub fn status_for(
        &self,
        model_id: &str,
        active_model_id: Option<&str>,
    ) -> Result<ManagedLocalModelStatus, String> {
        let spec = self
            .find_spec(model_id)
            .ok_or_else(|| "Unknown managed dictation model".to_owned())?;
        let state = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.states.get(&spec.id).cloned()
        };
        Ok(self.status_for_spec(spec, state.as_ref(), active_model_id))
    }

    fn status_for_spec(
        &self,
        spec: &CuratedModelSpec,
        state: Option<&RuntimeModelState>,
        active_model_id: Option<&str>,
    ) -> ManagedLocalModelStatus {
        let total_bytes = spec.total_bytes();
        let active = active_model_id == Some(spec.id.as_str());
        let dir = self.models_root.join(&spec.id);

        if let Some(rt) = state {
            match rt.phase {
                ManagedLocalModelPhase::Downloading | ManagedLocalModelPhase::Verifying => {
                    return ManagedLocalModelStatus {
                        id: spec.id.clone(),
                        name: spec.name.clone(),
                        summary: spec.summary.clone(),
                        languages: spec.languages.clone(),
                        total_bytes,
                        downloaded_bytes: rt.downloaded_bytes.min(total_bytes),
                        phase: rt.phase,
                        resumable: false,
                        error: None,
                        active,
                        audio_destination: DictationAudioDestination::DeviceOnly,
                    };
                }
                ManagedLocalModelPhase::Failed => {
                    let partial = partial_bytes_on_disk(&dir, spec);
                    return ManagedLocalModelStatus {
                        id: spec.id.clone(),
                        name: spec.name.clone(),
                        summary: spec.summary.clone(),
                        languages: spec.languages.clone(),
                        total_bytes,
                        downloaded_bytes: partial.min(total_bytes),
                        phase: ManagedLocalModelPhase::Failed,
                        resumable: partial > 0,
                        error: rt.error.clone(),
                        active,
                        audio_destination: DictationAudioDestination::DeviceOnly,
                    };
                }
                ManagedLocalModelPhase::Installed | ManagedLocalModelPhase::NotInstalled => {}
            }
        }

        if is_verified_installed(&dir, spec) {
            return ManagedLocalModelStatus {
                id: spec.id.clone(),
                name: spec.name.clone(),
                summary: spec.summary.clone(),
                languages: spec.languages.clone(),
                total_bytes,
                downloaded_bytes: total_bytes,
                phase: ManagedLocalModelPhase::Installed,
                resumable: false,
                error: None,
                active,
                audio_destination: DictationAudioDestination::DeviceOnly,
            };
        }

        let partial = partial_bytes_on_disk(&dir, spec);
        ManagedLocalModelStatus {
            id: spec.id.clone(),
            name: spec.name.clone(),
            summary: spec.summary.clone(),
            languages: spec.languages.clone(),
            total_bytes,
            downloaded_bytes: partial.min(total_bytes),
            phase: ManagedLocalModelPhase::NotInstalled,
            resumable: partial > 0,
            error: None,
            active,
            audio_destination: DictationAudioDestination::DeviceOnly,
        }
    }

    pub fn start_download(
        &self,
        model_id: &str,
        active_model_id: Option<&str>,
    ) -> Result<ManagedLocalModelStatus, String> {
        validate_model_id(model_id)?;
        let spec = self
            .find_spec(model_id)
            .cloned()
            .ok_or_else(|| "Unknown managed dictation model".to_owned())?;
        let dir = self.model_dir(model_id)?;
        if is_verified_installed(&dir, &spec) {
            return self.status_for(model_id, active_model_id);
        }
        let initial_downloaded = partial_bytes_on_disk(&dir, &spec);

        let existing_state = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.deleting.contains(model_id) {
                return Err("Model is currently being deleted".into());
            }
            if guard.jobs.contains_key(model_id) {
                Some(guard.states.get(model_id).cloned())
            } else {
                guard.next_generation += 1;
                let generation = guard.next_generation;
                let cancel = CancellationToken::new();
                let (done_tx, done_rx) = watch::channel(false);
                guard.states.insert(
                    model_id.to_owned(),
                    RuntimeModelState {
                        phase: ManagedLocalModelPhase::Downloading,
                        downloaded_bytes: initial_downloaded,
                        error: None,
                        generation,
                    },
                );
                guard.jobs.insert(
                    model_id.to_owned(),
                    ActiveJob {
                        generation,
                        cancel: cancel.clone(),
                        done: done_rx,
                    },
                );
                let manager = self.clone();
                let spec_clone = spec.clone();
                let dir_clone = dir.clone();
                tokio::spawn(async move {
                    let outcome = manager
                        .run_download_pipeline(&spec_clone, generation, cancel.clone())
                        .await;
                    let failed_partial = if matches!(outcome, Err(DownloadFailure::Failed(_))) {
                        Some(partial_bytes_on_disk(&dir_clone, &spec_clone))
                    } else {
                        None
                    };
                    let mut guard = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
                    let current_gen = guard.jobs.get(&spec_clone.id).map(|job| job.generation);
                    if current_gen == Some(generation) {
                        guard.jobs.remove(&spec_clone.id);
                        match outcome {
                            Ok(()) => {
                                guard.states.insert(
                                    spec_clone.id.clone(),
                                    RuntimeModelState {
                                        phase: ManagedLocalModelPhase::Installed,
                                        downloaded_bytes: spec_clone.total_bytes(),
                                        error: None,
                                        generation,
                                    },
                                );
                            }
                            Err(DownloadFailure::Cancelled) => {
                                guard.states.remove(&spec_clone.id);
                            }
                            Err(DownloadFailure::Failed(message)) => {
                                guard.states.insert(
                                    spec_clone.id.clone(),
                                    RuntimeModelState {
                                        phase: ManagedLocalModelPhase::Failed,
                                        downloaded_bytes: failed_partial.unwrap_or(0),
                                        error: Some(message),
                                        generation,
                                    },
                                );
                            }
                        }
                    }
                    let _ = done_tx.send_replace(true);
                });
                None
            }
        };

        if let Some(state) = existing_state {
            return Ok(self.status_for_spec(&spec, state.as_ref(), active_model_id));
        }

        self.status_for(model_id, active_model_id)
    }

    pub async fn wait_for_download(&self, model_id: &str) {
        let done = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.jobs.get(model_id).map(|job| job.done.clone())
        };
        if let Some(mut done) = done {
            let _ = done.wait_for(|&finished| finished).await;
        }
    }

    pub async fn cancel_download(
        &self,
        model_id: &str,
        remove_partial: bool,
        active_model_id: Option<&str>,
    ) -> Result<ManagedLocalModelStatus, String> {
        validate_model_id(model_id)?;
        let _spec = self
            .find_spec(model_id)
            .ok_or_else(|| "Unknown managed dictation model".to_owned())?;
        let job_done = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.states.remove(model_id);
            if let Some(job) = guard.jobs.remove(model_id) {
                job.cancel.cancel();
                Some(job.done)
            } else {
                None
            }
        };
        if let Some(mut done) = job_done {
            let _ =
                tokio::time::timeout(Duration::from_secs(5), done.wait_for(|&finished| finished))
                    .await;
        }
        if remove_partial {
            let staging = self.model_dir(model_id)?.join(STAGING_DIR_NAME);
            if tokio::fs::try_exists(&staging).await.unwrap_or(false) {
                let _ = tokio::fs::remove_dir_all(&staging).await;
            }
        }
        self.status_for(model_id, active_model_id)
    }

    pub async fn delete_model(
        &self,
        model_id: &str,
        sidecar: &SidecarManager,
        active_model_id: Option<&str>,
    ) -> Result<ManagedLocalModelStatus, String> {
        validate_model_id(model_id)?;
        let _spec = self
            .find_spec(model_id)
            .ok_or_else(|| "Unknown managed dictation model".to_owned())?;

        // Reserve exclusive deletion state before cancelling active jobs so no concurrent
        // start_download can interleave with directory removal.
        let _deleting_guard = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !guard.deleting.insert(model_id.to_owned()) {
                return Err("Model is already being deleted".into());
            }
            DeletingGuard {
                inner: self.inner.clone(),
                model_id: model_id.to_owned(),
            }
        };

        let _ = self
            .cancel_download(model_id, true, active_model_id)
            .await?;
        sidecar.unload_if_loaded(model_id).await;
        let dir = self.model_dir(model_id)?;
        if tokio::fs::try_exists(&dir).await.unwrap_or(false) {
            tokio::fs::remove_dir_all(&dir)
                .await
                .map_err(|error| format!("Could not remove model files: {error}"))?;
        }
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.states.remove(model_id);
        }
        self.status_for(model_id, active_model_id)
    }

    pub async fn shutdown(&self) {
        let jobs: Vec<(CancellationToken, watch::Receiver<bool>)> = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut guard.jobs)
                .into_values()
                .map(|job| (job.cancel, job.done))
                .collect()
        };
        for (cancel, _) in &jobs {
            cancel.cancel();
        }
        for (_, mut done) in jobs {
            let _ =
                tokio::time::timeout(Duration::from_secs(2), done.wait_for(|&finished| finished))
                    .await;
        }
    }

    fn update_progress(
        &self,
        model_id: &str,
        generation: u64,
        phase: ManagedLocalModelPhase,
        bytes: u64,
    ) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = guard.states.get_mut(model_id)
            && state.generation == generation
        {
            state.phase = phase;
            state.downloaded_bytes = bytes;
        }
    }

    async fn run_download_pipeline(
        &self,
        spec: &CuratedModelSpec,
        generation: u64,
        cancel: CancellationToken,
    ) -> Result<(), DownloadFailure> {
        let dir = self.model_dir(&spec.id).map_err(DownloadFailure::Failed)?;
        let staging_dir = dir.join(STAGING_DIR_NAME);
        tokio::fs::create_dir_all(&staging_dir).await.map_err(|e| {
            DownloadFailure::Failed(format!("Could not prepare model directory: {e}"))
        })?;

        let mut completed_prefix_bytes: u64 = 0;
        for file in &spec.files {
            if cancel.is_cancelled() {
                return Err(DownloadFailure::Cancelled);
            }
            let part_path =
                staging_part_path(&staging_dir, &file.path).map_err(DownloadFailure::Failed)?;
            if let Some(parent) = part_path.parent() {
                tokio::fs::create_dir_all(parent).await.map_err(|e| {
                    DownloadFailure::Failed(format!("Could not create staging directory: {e}"))
                })?;
            }
            self.download_file_with_mirrors(
                spec,
                file,
                &part_path,
                completed_prefix_bytes,
                generation,
                &cancel,
            )
            .await?;
            completed_prefix_bytes = completed_prefix_bytes.saturating_add(file.size);
        }

        if cancel.is_cancelled() {
            return Err(DownloadFailure::Cancelled);
        }
        self.update_progress(
            &spec.id,
            generation,
            ManagedLocalModelPhase::Verifying,
            spec.total_bytes(),
        );

        let verify_staging = staging_dir.clone();
        let verify_files = spec.files.clone();
        let verify_cancel = cancel.clone();
        let verify_result = tokio::task::spawn_blocking(move || {
            for file in &verify_files {
                let part = staging_part_path(&verify_staging, &file.path)
                    .map_err(DownloadFailure::Failed)?;
                verify_file_sha256(&part, file.size, &file.sha256, &verify_cancel)?;
            }
            Ok::<(), DownloadFailure>(())
        })
        .await
        .map_err(|_| DownloadFailure::Failed("Verification worker failed".into()))?;

        match verify_result {
            Ok(()) => {}
            Err(DownloadFailure::Cancelled) => return Err(DownloadFailure::Cancelled),
            Err(DownloadFailure::Failed(err)) => {
                for file in &spec.files {
                    if let Ok(part) = staging_part_path(&staging_dir, &file.path) {
                        let _ = tokio::fs::remove_file(part).await;
                    }
                }
                return Err(DownloadFailure::Failed(err));
            }
        }

        for file in &spec.files {
            if cancel.is_cancelled() {
                return Err(DownloadFailure::Cancelled);
            }
            let rel = validate_relative_file_path(&file.path).map_err(DownloadFailure::Failed)?;
            let part =
                staging_part_path(&staging_dir, &file.path).map_err(DownloadFailure::Failed)?;
            let dest = dir.join(rel);
            if let Some(parent) = dest.parent() {
                tokio::fs::create_dir_all(parent).await.map_err(|e| {
                    DownloadFailure::Failed(format!("Could not create target directory: {e}"))
                })?;
            }
            // Atomic replacement without pre-removing dest so a failed rename never leaves a gap.
            tokio::fs::rename(&part, &dest).await.map_err(|e| {
                DownloadFailure::Failed(format!("Could not install model file: {e}"))
            })?;
        }

        if cancel.is_cancelled() {
            return Err(DownloadFailure::Cancelled);
        }

        let manifest = VerifiedManifest {
            model_id: spec.id.clone(),
            repo: spec.repo.clone(),
            revision: spec.revision.clone(),
            files: spec
                .files
                .iter()
                .map(|file| VerifiedManifestFile {
                    path: file.path.clone(),
                    size: file.size,
                    sha256: file.sha256.to_ascii_lowercase(),
                })
                .collect(),
            verified_at_unix_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0),
        };
        let manifest_bytes = serde_json::to_vec_pretty(&manifest)
            .map_err(|e| DownloadFailure::Failed(format!("Could not encode manifest: {e}")))?;
        let manifest_tmp = dir.join(format!("{VERIFIED_MANIFEST_FILE}.tmp"));
        let manifest_dest = dir.join(VERIFIED_MANIFEST_FILE);
        let mut tmp_file = tokio::fs::File::create(&manifest_tmp)
            .await
            .map_err(|e| DownloadFailure::Failed(format!("Could not create manifest: {e}")))?;
        tmp_file
            .write_all(&manifest_bytes)
            .await
            .map_err(|e| DownloadFailure::Failed(format!("Could not write manifest: {e}")))?;
        tmp_file
            .sync_all()
            .await
            .map_err(|e| DownloadFailure::Failed(format!("Could not sync manifest: {e}")))?;
        drop(tmp_file);
        tokio::fs::rename(&manifest_tmp, &manifest_dest)
            .await
            .map_err(|e| DownloadFailure::Failed(format!("Could not finalize manifest: {e}")))?;
        let _ = tokio::fs::remove_dir_all(&staging_dir).await;
        Ok(())
    }

    async fn download_file_with_mirrors(
        &self,
        spec: &CuratedModelSpec,
        file: &ModelFileSpec,
        part_path: &Path,
        completed_prefix_bytes: u64,
        generation: u64,
        cancel: &CancellationToken,
    ) -> Result<(), DownloadFailure> {
        let mut last_error = String::from("No download mirror configured");
        for mirror in self.mirrors.iter() {
            if cancel.is_cancelled() {
                return Err(DownloadFailure::Cancelled);
            }
            let url_res = if self.strict_mirror_policy {
                resolve_file_url(mirror, &spec.repo, &spec.revision, &file.path)
            } else {
                resolve_file_url_unrestricted(mirror, &spec.repo, &spec.revision, &file.path)
            };
            let url = match url_res {
                Ok(url) => url,
                Err(err) => {
                    last_error = err;
                    continue;
                }
            };
            match self
                .download_file_from_url(
                    &spec.id,
                    &url,
                    file,
                    part_path,
                    completed_prefix_bytes,
                    generation,
                    cancel,
                )
                .await
            {
                Ok(()) => return Ok(()),
                Err(DownloadFailure::Cancelled) => return Err(DownloadFailure::Cancelled),
                Err(DownloadFailure::Failed(err)) => {
                    last_error = err;
                }
            }
        }
        Err(DownloadFailure::Failed(last_error))
    }

    #[allow(clippy::too_many_arguments)]
    async fn download_file_from_url(
        &self,
        model_id: &str,
        url: &reqwest::Url,
        file: &ModelFileSpec,
        part_path: &Path,
        completed_prefix_bytes: u64,
        generation: u64,
        cancel: &CancellationToken,
    ) -> Result<(), DownloadFailure> {
        let mut existing_len = tokio::fs::metadata(part_path)
            .await
            .map(|m| m.len())
            .unwrap_or(0);
        if existing_len > file.size {
            let _ = tokio::fs::remove_file(part_path).await;
            existing_len = 0;
        }
        if existing_len == file.size && file.size > 0 {
            let verify_path = part_path.to_path_buf();
            let expected_size = file.size;
            let expected_sha = file.sha256.clone();
            let verify_cancel = cancel.clone();
            let intact = tokio::task::spawn_blocking(move || {
                verify_file_sha256(&verify_path, expected_size, &expected_sha, &verify_cancel)
            })
            .await
            .map_err(|_| DownloadFailure::Failed("Verification worker failed".into()))?;
            match intact {
                Ok(()) => {
                    self.update_progress(
                        model_id,
                        generation,
                        ManagedLocalModelPhase::Downloading,
                        completed_prefix_bytes.saturating_add(file.size),
                    );
                    return Ok(());
                }
                Err(DownloadFailure::Cancelled) => return Err(DownloadFailure::Cancelled),
                Err(DownloadFailure::Failed(_)) => {
                    // Full-size staged file is corrupt; discard and re-download cleanly.
                    let _ = tokio::fs::remove_file(part_path).await;
                    existing_len = 0;
                }
            }
        }

        let mut req = self.client.get(url.clone());
        if existing_len > 0 {
            req = req.header(RANGE, format!("bytes={existing_len}-"));
        }

        let response = tokio::select! {
            _ = cancel.cancelled() => return Err(DownloadFailure::Cancelled),
            res = tokio::time::timeout(self.header_timeout, req.send()) => match res {
                Ok(Ok(resp)) => resp,
                Ok(Err(e)) => return Err(DownloadFailure::Failed(format!("Download request failed: {e}"))),
                Err(_) => return Err(DownloadFailure::Failed("Download request timed out waiting for response".into())),
            },
        };

        let status = response.status();
        let (mut handle, mut written) = if existing_len > 0 && status == StatusCode::PARTIAL_CONTENT
        {
            let range_ok = response
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|raw| validate_content_range(raw, existing_len, file.size));
            if !range_ok {
                let _ = tokio::fs::remove_file(part_path).await;
                return Err(DownloadFailure::Failed(
                    "Mirror returned unexpected Content-Range header".into(),
                ));
            }
            let file_handle = OpenOptions::new()
                .append(true)
                .open(part_path)
                .await
                .map_err(|e| {
                    DownloadFailure::Failed(format!("Could not reopen partial download: {e}"))
                })?;
            (file_handle, existing_len)
        } else if status == StatusCode::OK {
            let file_handle = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(part_path)
                .await
                .map_err(|e| {
                    DownloadFailure::Failed(format!("Could not open staging file: {e}"))
                })?;
            (file_handle, 0u64)
        } else if existing_len > 0 && status == StatusCode::RANGE_NOT_SATISFIABLE {
            let _ = tokio::fs::remove_file(part_path).await;
            return Err(DownloadFailure::Failed(
                "Mirror rejected resume range; partial cache cleared".into(),
            ));
        } else {
            return Err(DownloadFailure::Failed(format!(
                "Mirror returned HTTP {}",
                status.as_u16()
            )));
        };

        self.update_progress(
            model_id,
            generation,
            ManagedLocalModelPhase::Downloading,
            completed_prefix_bytes.saturating_add(written),
        );

        let mut stream = response.bytes_stream();
        while let Some(chunk_res) = tokio::select! {
            _ = cancel.cancelled() => return Err(DownloadFailure::Cancelled),
            next = tokio::time::timeout(self.stream_idle_timeout, stream.next()) => match next {
                Ok(item) => item,
                Err(_) => return Err(DownloadFailure::Failed("Download stream stalled".into())),
            },
        } {
            let chunk = chunk_res
                .map_err(|e| DownloadFailure::Failed(format!("Stream interrupted: {e}")))?;
            let next_written = written.saturating_add(chunk.len() as u64);
            if next_written > file.size {
                let _ = handle.flush().await;
                drop(handle);
                let _ = tokio::fs::remove_file(part_path).await;
                return Err(DownloadFailure::Failed(format!(
                    "Downloaded payload exceeded expected size for {}",
                    file.path
                )));
            }
            handle
                .write_all(&chunk)
                .await
                .map_err(|e| DownloadFailure::Failed(format!("Could not write model data: {e}")))?;
            written = next_written;
            self.update_progress(
                model_id,
                generation,
                ManagedLocalModelPhase::Downloading,
                completed_prefix_bytes.saturating_add(written),
            );
        }
        handle
            .flush()
            .await
            .map_err(|e| DownloadFailure::Failed(format!("Could not flush model file: {e}")))?;
        if written != file.size {
            return Err(DownloadFailure::Failed(format!(
                "Incomplete download for {} ({written}/{} bytes)",
                file.path, file.size
            )));
        }
        Ok(())
    }
}

enum DownloadFailure {
    Cancelled,
    Failed(String),
}

fn staging_part_path(staging_dir: &Path, relative_file: &str) -> Result<PathBuf, String> {
    let rel = validate_relative_file_path(relative_file)?;
    let mut name = rel.as_os_str().to_os_string();
    name.push(".part");
    Ok(staging_dir.join(name))
}

pub(crate) fn validate_content_range(
    header: &str,
    expected_start: u64,
    expected_total: u64,
) -> bool {
    let Some(rest) = header.trim().strip_prefix("bytes ") else {
        return false;
    };
    let Some((range_part, total_part)) = rest.split_once('/') else {
        return false;
    };
    let Some((start_str, end_str)) = range_part.split_once('-') else {
        return false;
    };
    let Ok(start) = start_str.trim().parse::<u64>() else {
        return false;
    };
    let Ok(end) = end_str.trim().parse::<u64>() else {
        return false;
    };
    let Ok(total) = total_part.trim().parse::<u64>() else {
        return false;
    };
    start == expected_start
        && total == expected_total
        && expected_total > 0
        && end >= start
        && end < total
}

fn verify_file_sha256(
    path: &Path,
    expected_size: u64,
    expected_sha256: &str,
    cancel: &CancellationToken,
) -> Result<(), DownloadFailure> {
    let mut file = std::fs::File::open(path).map_err(|e| {
        DownloadFailure::Failed(format!(
            "Could not open downloaded file for verification: {e}"
        ))
    })?;
    let mut hasher = Sha256::new();
    let mut actual_size: u64 = 0;
    let mut buf = [0u8; 64 * 1024];
    loop {
        if cancel.is_cancelled() {
            return Err(DownloadFailure::Cancelled);
        }
        let n = std::io::Read::read(&mut file, &mut buf).map_err(|e| {
            DownloadFailure::Failed(format!(
                "Could not read downloaded file for verification: {e}"
            ))
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        actual_size = actual_size.saturating_add(n as u64);
    }
    if cancel.is_cancelled() {
        return Err(DownloadFailure::Cancelled);
    }
    if actual_size != expected_size {
        return Err(DownloadFailure::Failed(format!(
            "Size mismatch during verification (expected {expected_size} bytes, got {actual_size})"
        )));
    }
    let digest = hex::encode(hasher.finalize());
    if !digest.eq_ignore_ascii_case(expected_sha256) {
        return Err(DownloadFailure::Failed(format!(
            "Checksum verification failed (expected {expected_sha256}, got {digest})"
        )));
    }
    Ok(())
}

fn is_verified_installed(dir: &Path, spec: &CuratedModelSpec) -> bool {
    let manifest_path = dir.join(VERIFIED_MANIFEST_FILE);
    let Ok(bytes) = std::fs::read(&manifest_path) else {
        return false;
    };
    let Ok(manifest) = serde_json::from_slice::<VerifiedManifest>(&bytes) else {
        return false;
    };
    if manifest.model_id != spec.id
        || manifest.repo != spec.repo
        || manifest.revision != spec.revision
        || manifest.files.len() != spec.files.len()
    {
        return false;
    }
    for (recorded, expected) in manifest.files.iter().zip(spec.files.iter()) {
        if recorded.path != expected.path
            || recorded.size != expected.size
            || !recorded.sha256.eq_ignore_ascii_case(&expected.sha256)
        {
            return false;
        }
        let Ok(rel) = validate_relative_file_path(&expected.path) else {
            return false;
        };
        let Ok(meta) = std::fs::metadata(dir.join(rel)) else {
            return false;
        };
        if !meta.is_file() || meta.len() != expected.size {
            return false;
        }
    }
    true
}

fn partial_bytes_on_disk(dir: &Path, spec: &CuratedModelSpec) -> u64 {
    let staging = dir.join(STAGING_DIR_NAME);
    spec.files
        .iter()
        .map(|file| {
            staging_part_path(&staging, &file.path)
                .ok()
                .and_then(|p| std::fs::metadata(p).ok())
                .filter(|m| m.is_file())
                .map(|m| m.len().min(file.size))
                .unwrap_or(0)
        })
        .sum()
}
