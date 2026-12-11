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

//! Local client-side updater preferences and anti-loop restart tracking.

use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
};

pub(crate) const PREFERENCES_FILE: &str = "desktop-updater.json";
pub(crate) const DEFAULT_SCHEDULED_RESTART_TIME: &str = "04:00";
pub(crate) const MAX_CACHED_RELEASE_NOTES: usize = 5;

fn default_auto_check_and_download() -> bool {
    true
}

fn default_scheduled_restart_time() -> String {
    DEFAULT_SCHEDULED_RESTART_TIME.to_owned()
}

/// Validates a strict 24-hour local wall-clock time string in `"HH:MM"` format (`00:00`-`23:59`).
pub(crate) fn parse_hh_mm(raw: &str) -> Result<(u8, u8), String> {
    let bytes = raw.as_bytes();
    if bytes.len() != 5 || bytes[2] != b':' {
        return Err("Scheduled restart time must be in 24-hour HH:MM format (00:00-23:59).".into());
    }
    if !bytes[0].is_ascii_digit()
        || !bytes[1].is_ascii_digit()
        || !bytes[3].is_ascii_digit()
        || !bytes[4].is_ascii_digit()
    {
        return Err("Scheduled restart time must be in 24-hour HH:MM format (00:00-23:59).".into());
    }
    let hour = (bytes[0] - b'0') * 10 + (bytes[1] - b'0');
    let minute = (bytes[3] - b'0') * 10 + (bytes[4] - b'0');
    if hour > 23 || minute > 59 {
        return Err("Scheduled restart time must be between 00:00 and 23:59.".into());
    }
    Ok((hour, minute))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UpdaterPreferences {
    #[serde(default = "default_auto_check_and_download")]
    pub auto_check_and_download: bool,
    #[serde(default)]
    pub scheduled_restart_enabled: bool,
    #[serde(default = "default_scheduled_restart_time")]
    pub scheduled_restart_time: String,
}

impl Default for UpdaterPreferences {
    fn default() -> Self {
        Self {
            auto_check_and_download: default_auto_check_and_download(),
            scheduled_restart_enabled: false,
            scheduled_restart_time: default_scheduled_restart_time(),
        }
    }
}

impl UpdaterPreferences {
    fn sanitize(&mut self) {
        if parse_hh_mm(&self.scheduled_restart_time).is_err() {
            self.scheduled_restart_time = default_scheduled_restart_time();
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct UpdaterPreferencesPatch {
    pub auto_check_and_download: Option<bool>,
    pub scheduled_restart_enabled: Option<bool>,
    pub scheduled_restart_time: Option<String>,
}

/// Identifies one target version within a specific maintenance window date (`"YYYY-MM-DD"`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct VersionDateRecord {
    pub version: String,
    pub date: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CachedReleaseNotes {
    pub version: String,
    pub notes: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PersistedUpdaterState {
    #[serde(default = "default_auto_check_and_download")]
    pub auto_check_and_download: bool,
    #[serde(default)]
    pub scheduled_restart_enabled: bool,
    #[serde(default = "default_scheduled_restart_time")]
    pub scheduled_restart_time: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_auto_restart_attempt: Option<VersionDateRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped_auto_restart: Option<VersionDateRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_version: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cached_release_notes: BTreeMap<String, CachedReleaseNotes>,
}

impl Default for PersistedUpdaterState {
    fn default() -> Self {
        Self {
            auto_check_and_download: default_auto_check_and_download(),
            scheduled_restart_enabled: false,
            scheduled_restart_time: default_scheduled_restart_time(),
            last_auto_restart_attempt: None,
            skipped_auto_restart: None,
            last_seen_version: None,
            cached_release_notes: BTreeMap::new(),
        }
    }
}

fn sanitize_cached_release_notes(
    cache: &mut BTreeMap<String, CachedReleaseNotes>,
    keep_versions: &[&str],
) {
    cache.retain(|key, entry| {
        let key_trimmed = key.trim();
        if key_trimmed.is_empty() || key_trimmed != key {
            return false;
        }
        let Some(notes) = maka_updater::truncate_release_notes(&entry.notes) else {
            return false;
        };
        entry.version = key.clone();
        entry.notes = notes;
        entry.url = entry
            .url
            .as_deref()
            .filter(|url| maka_updater::is_safe_https_url(url))
            .map(str::to_owned);
        true
    });

    while cache.len() > MAX_CACHED_RELEASE_NOTES {
        let victim = cache
            .keys()
            .filter(|k| !keep_versions.iter().any(|keep| keep == &k.as_str()))
            .min_by(|a, b| maka_updater::compare_versions(a, b))
            .cloned();
        match victim {
            Some(key) => {
                cache.remove(&key);
            }
            None => break,
        }
    }
}

impl PersistedUpdaterState {
    pub(crate) fn preferences(&self) -> UpdaterPreferences {
        UpdaterPreferences {
            auto_check_and_download: self.auto_check_and_download,
            scheduled_restart_enabled: self.scheduled_restart_enabled,
            scheduled_restart_time: self.scheduled_restart_time.clone(),
        }
    }

    pub(crate) fn is_blocked_for(&self, version: &str, window_date: &str) -> bool {
        let matches = |record: &Option<VersionDateRecord>| {
            record
                .as_ref()
                .is_some_and(|entry| entry.version == version && entry.date == window_date)
        };
        matches(&self.last_auto_restart_attempt) || matches(&self.skipped_auto_restart)
    }
}

pub(crate) struct PreferencesStore {
    path: PathBuf,
    state: PersistedUpdaterState,
}

impl PreferencesStore {
    pub(crate) fn load(directory: &Path) -> Self {
        let path = directory.join(PREFERENCES_FILE);
        let state = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<PersistedUpdaterState>(&bytes) {
                Ok(mut parsed) => {
                    let mut prefs = parsed.preferences();
                    prefs.sanitize();
                    parsed.scheduled_restart_time = prefs.scheduled_restart_time;
                    parsed.last_seen_version = parsed
                        .last_seen_version
                        .as_deref()
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                        .map(str::to_owned);
                    let keep = parsed
                        .last_seen_version
                        .as_deref()
                        .map(|v| vec![v])
                        .unwrap_or_default();
                    sanitize_cached_release_notes(&mut parsed.cached_release_notes, &keep);
                    parsed
                }
                Err(error) => {
                    eprintln!("maka-desktop-shell: {}: {error}", path.display());
                    PersistedUpdaterState::default()
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                PersistedUpdaterState::default()
            }
            Err(error) => {
                eprintln!("maka-desktop-shell: {}: {error}", path.display());
                PersistedUpdaterState::default()
            }
        };
        Self { path, state }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn preferences(&self) -> UpdaterPreferences {
        self.state.preferences()
    }

    pub(crate) fn is_blocked_for(&self, version: &str, window_date: &str) -> bool {
        self.state.is_blocked_for(version, window_date)
    }

    pub(crate) fn last_seen_version(&self) -> Option<&str> {
        self.state.last_seen_version.as_deref()
    }

    pub(crate) fn cached_release_notes(&self, version: &str) -> Option<&CachedReleaseNotes> {
        self.state.cached_release_notes.get(version)
    }

    pub(crate) fn plan_mark_version_seen(&self, version: &str) -> Option<PersistedUpdaterState> {
        let trimmed = version.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(existing) = self.state.last_seen_version.as_deref()
            && maka_updater::compare_versions(existing, trimmed) != std::cmp::Ordering::Less
        {
            return None;
        }
        let mut next = self.state.clone();
        next.last_seen_version = Some(trimmed.to_owned());
        Some(next)
    }

    pub(crate) fn plan_cache_release_notes(
        &self,
        version: &str,
        notes: &str,
        url: Option<&str>,
        keep_version: &str,
    ) -> Option<PersistedUpdaterState> {
        let trimmed_version = version.trim();
        if trimmed_version.is_empty() {
            return None;
        }
        let cleaned_notes = maka_updater::truncate_release_notes(notes)?;
        let safe_url = url
            .filter(|candidate| maka_updater::is_safe_https_url(candidate))
            .map(str::to_owned);
        let entry = CachedReleaseNotes {
            version: trimmed_version.to_owned(),
            notes: cleaned_notes,
            url: safe_url,
        };
        if self.state.cached_release_notes.get(trimmed_version) == Some(&entry) {
            return None;
        }
        let mut next = self.state.clone();
        next.cached_release_notes
            .insert(trimmed_version.to_owned(), entry);
        sanitize_cached_release_notes(
            &mut next.cached_release_notes,
            &[keep_version, trimmed_version],
        );
        Some(next)
    }

    pub(crate) fn plan_patch(
        &self,
        patch: UpdaterPreferencesPatch,
    ) -> Result<PersistedUpdaterState, String> {
        let mut next = self.state.clone();
        if let Some(value) = patch.auto_check_and_download {
            next.auto_check_and_download = value;
        }
        if let Some(value) = patch.scheduled_restart_enabled {
            next.scheduled_restart_enabled = value;
        }
        if let Some(time) = patch.scheduled_restart_time {
            parse_hh_mm(&time)?;
            next.scheduled_restart_time = time;
        }
        Ok(next)
    }

    pub(crate) fn plan_attempt(&self, version: &str, window_date: &str) -> PersistedUpdaterState {
        let mut next = self.state.clone();
        next.last_auto_restart_attempt = Some(VersionDateRecord {
            version: version.to_owned(),
            date: window_date.to_owned(),
        });
        next
    }

    pub(crate) fn plan_clear_attempt_if_matches(
        &self,
        version: &str,
        window_date: &str,
    ) -> Option<PersistedUpdaterState> {
        let should_clear = self
            .state
            .last_auto_restart_attempt
            .as_ref()
            .is_some_and(|entry| entry.version == version && entry.date == window_date);
        if !should_clear {
            return None;
        }
        let mut next = self.state.clone();
        next.last_auto_restart_attempt = None;
        Some(next)
    }

    pub(crate) fn plan_skip(&self, version: &str, window_date: &str) -> PersistedUpdaterState {
        let mut next = self.state.clone();
        next.skipped_auto_restart = Some(VersionDateRecord {
            version: version.to_owned(),
            date: window_date.to_owned(),
        });
        next
    }

    pub(crate) fn commit(&mut self, state: PersistedUpdaterState) {
        self.state = state;
    }

    #[cfg(test)]
    pub(crate) fn apply_patch(
        &mut self,
        patch: UpdaterPreferencesPatch,
    ) -> Result<UpdaterPreferences, String> {
        let next = self.plan_patch(patch)?;
        persist_state(&self.path, &next)?;
        self.commit(next);
        Ok(self.state.preferences())
    }
}

pub(crate) fn persist_state(path: &Path, state: &PersistedUpdaterState) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "Updater preferences path has no parent directory.".to_owned())?;
    std::fs::create_dir_all(parent).map_err(|error| {
        format!(
            "Failed to create updater preferences directory {}: {error}",
            parent.display()
        )
    })?;
    let bytes = serde_json::to_vec_pretty(state)
        .map_err(|error| format!("Failed to serialize updater preferences: {error}"))?;
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|error| {
        format!(
            "Failed to create temporary updater preferences file in {}: {error}",
            parent.display()
        )
    })?;
    temp.write_all(&bytes)
        .and_then(|()| temp.as_file().sync_all())
        .map_err(|error| format!("Failed to write updater preferences: {error}"))?;
    temp.persist(path).map_err(|error| {
        format!(
            "Failed to persist updater preferences {}: {}",
            path.display(),
            error.error
        )
    })?;
    Ok(())
}
