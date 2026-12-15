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

//! Atomic sidecar file reporting in-progress database migrations for a State Root.

use crate::{migration::MigrationProgress, root::ROOT_DATABASE};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const MIGRATING_SUFFIX: &str = ".migrating";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartupMigrationStatus {
    pub pid: u32,
    pub completed: usize,
    pub total: usize,
    pub version: i64,
    pub description: String,
    pub started_at_ms: u64,
    pub updated_at_ms: u64,
}

impl StartupMigrationStatus {
    /// Sidecar status file path for a State Root directory.
    pub fn path_for_root(root_dir: &Path) -> PathBuf {
        path_for_database(&root_dir.join(ROOT_DATABASE))
    }

    /// Reads the active migration status for `root_dir`, ignoring absent or
    /// stale files left behind by a dead process.
    pub fn read_active(root_dir: &Path) -> Option<Self> {
        read_active_at(&Self::path_for_root(root_dir))
    }
}

pub(crate) fn path_for_database(db_path: &Path) -> PathBuf {
    let mut name = db_path.as_os_str().to_os_string();
    name.push(MIGRATING_SUFFIX);
    PathBuf::from(name)
}

fn read_active_at(path: &Path) -> Option<StartupMigrationStatus> {
    let bytes = fs::read(path).ok()?;
    let status: StartupMigrationStatus = serde_json::from_slice(&bytes).ok()?;
    if status.total == 0 || !pid_is_alive(status.pid) {
        return None;
    }
    Some(status)
}

/// RAII writer that publishes progress atomically and removes the sidecar on drop.
pub(crate) struct StartupMigrationGuard {
    path: PathBuf,
    started_at_ms: u64,
    written: bool,
}

impl StartupMigrationGuard {
    pub(crate) fn for_database(db_path: &Path) -> Self {
        Self {
            path: path_for_database(db_path),
            started_at_ms: now_ms(),
            written: false,
        }
    }

    pub(crate) fn update(&mut self, progress: &MigrationProgress) {
        let status = StartupMigrationStatus {
            pid: std::process::id(),
            completed: progress.completed,
            total: progress.total,
            version: progress.version,
            description: progress.description.to_owned(),
            started_at_ms: self.started_at_ms,
            updated_at_ms: now_ms(),
        };
        if let Ok(bytes) = serde_json::to_vec(&status) {
            let tmp = temp_path(&self.path, status.pid);
            if fs::write(&tmp, &bytes).is_ok() && fs::rename(&tmp, &self.path).is_ok() {
                self.written = true;
            } else {
                let _ = fs::remove_file(&tmp);
            }
        }
    }
}

impl Drop for StartupMigrationGuard {
    fn drop(&mut self) {
        if self.written {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn temp_path(path: &Path, pid: u32) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".{pid}.tmp"));
    PathBuf::from(name)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(unix)]
fn pid_is_alive(pid: u32) -> bool {
    let Ok(raw) = i32::try_from(pid) else {
        return false;
    };
    if raw <= 0 {
        return false;
    }
    // SAFETY: kill(pid, 0) only probes process existence without sending a signal.
    let rc = unsafe { libc::kill(raw, 0) };
    if rc == 0 {
        return true;
    }
    matches!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM)
    )
}

#[cfg(windows)]
fn pid_is_alive(pid: u32) -> bool {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_ACCESS_DENIED, STILL_ACTIVE},
        System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    };
    if pid == 0 {
        return false;
    }
    // SAFETY: OpenProcess probes a PID with read-only limited query access and closes the handle.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return std::io::Error::last_os_error().raw_os_error() == Some(ERROR_ACCESS_DENIED as i32);
    }
    let mut exit_code: u32 = 0;
    // SAFETY: handle is a valid non-null process handle and exit_code is writable.
    let ok = unsafe { GetExitCodeProcess(handle, &mut exit_code) };
    // SAFETY: handle was opened by OpenProcess above.
    unsafe { CloseHandle(handle) };
    ok != 0 && exit_code == STILL_ACTIVE as u32
}

#[cfg(not(any(unix, windows)))]
fn pid_is_alive(_pid: u32) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guard_writes_active_status_and_cleans_up_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join(ROOT_DATABASE);
        assert!(StartupMigrationStatus::read_active(dir.path()).is_none());

        {
            let mut guard = StartupMigrationGuard::for_database(&db);
            guard.update(&MigrationProgress {
                completed: 1,
                total: 4,
                version: 89,
                description: "compress recall",
            });
            let active = StartupMigrationStatus::read_active(dir.path())
                .expect("live process migration status should be readable");
            assert_eq!(active.pid, std::process::id());
            assert_eq!(active.completed, 1);
            assert_eq!(active.total, 4);
            assert_eq!(active.version, 89);
            assert_eq!(active.description, "compress recall");
        }

        assert!(
            StartupMigrationStatus::read_active(dir.path()).is_none(),
            "guard drop must remove sidecar status file"
        );
    }

    #[test]
    fn stale_status_for_dead_pid_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = StartupMigrationStatus::path_for_root(dir.path());
        let stale = StartupMigrationStatus {
            pid: u32::MAX,
            completed: 0,
            total: 3,
            version: 88,
            description: "stale".into(),
            started_at_ms: 1,
            updated_at_ms: 1,
        };
        fs::write(&path, serde_json::to_vec(&stale).unwrap()).unwrap();
        assert!(StartupMigrationStatus::read_active(dir.path()).is_none());
    }
}
