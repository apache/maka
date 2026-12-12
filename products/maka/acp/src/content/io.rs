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

use super::active;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    sync::Mutex,
};
use tokio_util::sync::CancellationToken;

pub(super) struct ValidatedFile {
    file: Mutex<File>,
    pub bytes: usize,
    pub digest: String,
    modified: Option<std::time::SystemTime>,
}

impl ValidatedFile {
    pub(super) fn read_range(&self, range: std::ops::Range<usize>) -> Result<Vec<u8>, String> {
        if range.end > self.bytes || range.start > range.end {
            return Err("Attachment read exceeds immutable payload".into());
        }
        let mut file = self.file.lock().unwrap();
        let meta = file.metadata().map_err(|e| e.to_string())?;
        if meta.len() != self.bytes as u64 || meta.modified().ok() != self.modified {
            return Err("Resource changed while reading".into());
        }
        file.seek(SeekFrom::Start(range.start as u64))
            .map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; range.end - range.start];
        file.read_exact(&mut buf).map_err(|e| e.to_string())?;
        Ok(buf)
    }
}

pub(super) async fn open_validated(
    path: PathBuf,
    cancel: &CancellationToken,
) -> Result<ValidatedFile, crate::Error> {
    let worker_cancel = cancel.child_token();
    let worker_guard = worker_cancel.clone().drop_guard();
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err("Prompt cancelled".into()),
        result = tokio::task::spawn_blocking(move || open_and_hash_file(path, worker_cancel)) => result?,
    };
    drop(worker_guard);
    result
}

fn open_and_hash_file(
    path: PathBuf,
    cancel: CancellationToken,
) -> Result<ValidatedFile, crate::Error> {
    active(&cancel)?;
    if !path.is_absolute()
        || path
            .to_str()
            .is_none_or(|s| s.chars().any(char::is_control))
    {
        return Err("Invalid local resource path".into());
    }
    let before = std::fs::symlink_metadata(&path)?;
    if !before.is_file() {
        return Err("Resource must be a regular file, not a symlink".into());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let mut file = options.open(&path)?;
    let opened = file.metadata()?;
    if !opened.is_file() {
        return Err("Invalid local resource file".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if opened.file_attributes() & 0x400 != 0 {
            return Err("Resource is a reparse point".into());
        }
    }
    let total_bytes = usize::try_from(opened.len())?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut remaining = opened.len();
    let mut hashed = 0u64;
    while remaining > 0 {
        active(&cancel)?;
        let chunk = usize::try_from(remaining.min(buffer.len() as u64))?;
        let count = file.read(&mut buffer[..chunk])?;
        if count == 0 {
            return Err("Resource changed while reading".into());
        }
        hasher.update(&buffer[..count]);
        remaining -= u64::try_from(count)?;
        hashed += u64::try_from(count)?;
    }
    active(&cancel)?;
    let after = file.metadata()?;
    if after.len() != opened.len()
        || hashed != opened.len()
        || after.modified().ok() != opened.modified().ok()
    {
        return Err("Resource changed while reading".into());
    }
    Ok(ValidatedFile {
        file: Mutex::new(file),
        bytes: total_bytes,
        digest: format!("sha256:{}", hex::encode(hasher.finalize())),
        modified: opened.modified().ok(),
    })
}

#[cfg(test)]
pub(super) async fn read(
    path: PathBuf,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, crate::Error> {
    let worker_cancel = cancel.child_token();
    let worker_guard = worker_cancel.clone().drop_guard();
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err("Prompt cancelled".into()),
        result = tokio::task::spawn_blocking(move || read_file(path, worker_cancel)) => result?,
    };
    drop(worker_guard);
    result
}

#[cfg(test)]
fn read_file(path: PathBuf, cancel: CancellationToken) -> Result<Vec<u8>, crate::Error> {
    active(&cancel)?;
    if !path.is_absolute()
        || path
            .to_str()
            .is_none_or(|s| s.chars().any(char::is_control))
    {
        return Err("Invalid local resource path".into());
    }
    let before = std::fs::symlink_metadata(&path)?;
    if !before.is_file() {
        return Err("Resource must be a regular file, not a symlink".into());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let mut file = options.open(&path)?;
    let opened = file.metadata()?;
    if !opened.is_file() {
        return Err("Invalid local resource file".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if opened.file_attributes() & 0x400 != 0 {
            return Err("Resource is a reparse point".into());
        }
    }
    let mut bytes = Vec::new();
    let mut buffer = [0; 64 * 1024];
    let mut remaining = opened.len();
    while remaining > 0 {
        active(&cancel)?;
        let chunk = usize::try_from(remaining.min(buffer.len() as u64))?;
        let count = file.read(&mut buffer[..chunk])?;
        if count == 0 {
            return Err("Resource changed while reading".into());
        }
        remaining -= u64::try_from(count)?;
        bytes.try_reserve(count)?;
        bytes.extend_from_slice(&buffer[..count]);
    }
    active(&cancel)?;
    let after = file.metadata()?;
    if after.len() != opened.len()
        || u64::try_from(bytes.len())? != opened.len()
        || after.modified().ok() != opened.modified().ok()
    {
        return Err("Resource changed while reading".into());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn regular_file_and_cancelled_read() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), b"context").unwrap();
        let token = CancellationToken::new();
        assert_eq!(read(file.path().into(), &token).await.unwrap(), b"context");
        token.cancel();
        assert!(read(file.path().into(), &token).await.is_err());
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn rejects_fifo_and_symlink_without_blocking() {
        use std::{ffi::CString, os::unix::fs::symlink};
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("fifo");
        let name = CString::new(fifo.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let link = dir.path().join("link");
        symlink(&fifo, &link).unwrap();
        let token = CancellationToken::new();
        assert!(read(fifo, &token).await.is_err());
        assert!(read(link, &token).await.is_err());
    }
}
