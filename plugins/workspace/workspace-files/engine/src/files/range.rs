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

//! Bounded byte-range reads for binary previews (e.g. PDF pagination) without buffering full files.
use super::preview::{same_file, same_version, time};
use super::*;
use cap_fs_ext::MetadataExt;
use cap_std::fs::Metadata;
use maka_agent_facts::artifact::content_digest;
use std::io::{Read, Seek, SeekFrom};

/// Hard ceiling for a single range read request (256 KiB raw; ~341 KiB Base64),
/// comfortably within the remote WebSocket 2 MiB message limit.
pub const MAX_RANGE_BYTES: usize = 256 * 1024;
/// Exact maximum Base64 length for MAX_RANGE_BYTES raw bytes.
pub const MAX_RANGE_BASE64_BYTES: usize = MAX_RANGE_BYTES.div_ceil(3) * 4;
const MIME_SNIFF_BYTES: usize = 1024;
const DEFAULT_BINARY_MIME: &str = "application/octet-stream";

/// One bounded byte slice captured from a regular file without reading the full file.
#[derive(Debug, PartialEq, Eq)]
pub struct FileRangeSlice {
    pub data: Vec<u8>,
    pub offset: u64,
    pub bytes_read: u64,
    pub total_bytes: u64,
    pub eof: bool,
    pub version: String,
    pub mime_type: String,
}

/// Value extracted from a regular file under permission and TOCTOU consistency guards.
#[derive(Debug, PartialEq, Eq)]
pub struct RegularFileSnapshot<T> {
    pub version: String,
    pub bytes: u64,
    pub value: T,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RegularFileCapture<T> {
    Ready(RegularFileSnapshot<T>),
    Absent,
    Changed,
    Unsupported { file_kind: FileKind },
}

#[derive(Debug, PartialEq, Eq)]
pub enum FileRangeCapture {
    Ready(FileRangeSlice),
    VersionMismatch {
        current_version: String,
        total_bytes: u64,
    },
    Absent,
    Unsupported {
        file_kind: FileKind,
    },
}

enum ExternalTarget {
    Absent,
    Unsupported { file_kind: FileKind },
    Regular { canonical_path: PathBuf },
}

struct OpenedWorkspaceRegular {
    directory: Directory,
    name: std::ffi::OsString,
    file: cap_std::fs::File,
    before: Metadata,
    total_bytes: u64,
    version: String,
}

enum WorkspaceOpenOutcome {
    Opened(Box<OpenedWorkspaceRegular>),
    Absent,
    Changed {
        directory: Directory,
        name: std::ffi::OsString,
    },
    Unsupported {
        file_kind: FileKind,
    },
}

struct OpenedExternalRegular {
    target_path: PathBuf,
    file: std::fs::File,
    before: std::fs::Metadata,
    total_bytes: u64,
    version: String,
}

enum ExternalOpenOutcome {
    Opened(Box<OpenedExternalRegular>),
    Absent,
    Changed,
    Unsupported { file_kind: FileKind },
}

impl Directory {
    /// Read a bounded byte range under the workspace read policy and sandbox boundaries.
    pub fn read_permitted_file_range(
        &self,
        path: &WorkspacePath,
        offset: u64,
        limit: usize,
        expected_version: Option<&str>,
        policy: Option<&maka_sandbox::filesystem::Compiled>,
        cancel: &AtomicBool,
    ) -> io::Result<FileRangeCapture> {
        validate_limit(limit)?;
        self.check_read_policy(path, policy)?;
        expose(self.capture_file_range(path, offset, limit, expected_version, cancel, || {}))
    }

    /// Read a bounded byte range from a Host-local file outside the workspace for read-only preview.
    pub fn read_external_file_range(
        path: &Path,
        offset: u64,
        limit: usize,
        expected_version: Option<&str>,
        cancel: &AtomicBool,
    ) -> io::Result<FileRangeCapture> {
        expose(capture_external_file_range(
            path,
            offset,
            limit,
            expected_version,
            cancel,
            || {},
        ))
    }

    /// Open a permitted workspace regular file, run `read`, and verify TOCTOU version consistency.
    pub fn read_permitted_regular_file<T, F>(
        &self,
        path: &WorkspacePath,
        policy: Option<&maka_sandbox::filesystem::Compiled>,
        cancel: &AtomicBool,
        read: F,
    ) -> io::Result<RegularFileCapture<T>>
    where
        F: FnOnce(&mut cap_std::fs::File, u64) -> io::Result<T>,
    {
        self.check_read_policy(path, policy)?;
        expose(self.capture_workspace_regular(path, cancel, read))
    }

    /// Open a Host-local regular file outside the workspace with `O_NONBLOCK | O_NOFOLLOW`,
    /// run `read`, and verify TOCTOU version consistency.
    pub fn read_external_regular_file<T, F>(
        path: &Path,
        cancel: &AtomicBool,
        read: F,
    ) -> io::Result<RegularFileCapture<T>>
    where
        F: FnOnce(&mut std::fs::File, u64) -> io::Result<T>,
    {
        expose(capture_external_regular(path, cancel, read))
    }

    fn open_workspace_regular(
        &self,
        path: &WorkspacePath,
        cancel: &AtomicBool,
    ) -> io::Result<WorkspaceOpenOutcome> {
        interrupted(cancel)?;
        let (directory, name) = match self.file_parent(path, cancel) {
            Ok(parent) => parent,
            Err(reason) if reason.kind() == io::ErrorKind::NotFound => {
                return Ok(WorkspaceOpenOutcome::Absent);
            }
            Err(reason) => return Err(reason),
        };
        directory.validate_inner()?;
        let target = directory.anchors.last().expect("file parent anchor");

        let visible = match target.directory.symlink_metadata(&name) {
            Ok(value) => value,
            Err(reason) if reason.kind() == io::ErrorKind::NotFound => {
                directory.validate_inner()?;
                return Ok(WorkspaceOpenOutcome::Absent);
            }
            Err(reason) => return Err(reason),
        };
        let kind = cap_file_kind(&visible);
        if kind != FileKind::File {
            return Ok(WorkspaceOpenOutcome::Unsupported { file_kind: kind });
        }

        let file = match target
            .directory
            .open_with(&name, crate::workspace::options().read(true))
        {
            Ok(file) => file,
            Err(reason) if reason.kind() == io::ErrorKind::NotFound => {
                directory.validate_inner()?;
                return Ok(WorkspaceOpenOutcome::Absent);
            }
            Err(reason) => return Err(reason),
        };
        let before = file.metadata()?;
        let open_kind = cap_file_kind(&before);
        if open_kind != FileKind::File {
            return Ok(WorkspaceOpenOutcome::Unsupported {
                file_kind: open_kind,
            });
        }
        if !same_file(&before, &visible) {
            return Ok(WorkspaceOpenOutcome::Changed { directory, name });
        }

        let total_bytes = before.len();
        let version = self.file_range_version(&directory, path, &before)?;
        Ok(WorkspaceOpenOutcome::Opened(Box::new(
            OpenedWorkspaceRegular {
                directory,
                name,
                file,
                before,
                total_bytes,
                version,
            },
        )))
    }

    fn verify_workspace_regular_unchanged(
        &self,
        opened: &OpenedWorkspaceRegular,
    ) -> io::Result<bool> {
        let target = opened.directory.anchors.last().expect("file parent anchor");
        let after = opened.file.metadata()?;
        let visible_after = match target.directory.symlink_metadata(&opened.name) {
            Ok(value) => Some(value),
            Err(reason) if reason.kind() == io::ErrorKind::NotFound => None,
            Err(reason) => return Err(reason),
        };
        opened.directory.validate_inner()?;
        self.validate_inner()?;
        Ok(visible_after.as_ref().is_some_and(|current| {
            same_version(&opened.before, &after).unwrap_or(false)
                && same_version(&opened.before, current).unwrap_or(false)
        }))
    }

    fn capture_workspace_regular<T, F>(
        &self,
        path: &WorkspacePath,
        cancel: &AtomicBool,
        read: F,
    ) -> io::Result<RegularFileCapture<T>>
    where
        F: FnOnce(&mut cap_std::fs::File, u64) -> io::Result<T>,
    {
        let mut opened = match self.open_workspace_regular(path, cancel)? {
            WorkspaceOpenOutcome::Opened(opened) => opened,
            WorkspaceOpenOutcome::Absent => return Ok(RegularFileCapture::Absent),
            WorkspaceOpenOutcome::Changed { .. } => return Ok(RegularFileCapture::Changed),
            WorkspaceOpenOutcome::Unsupported { file_kind } => {
                return Ok(RegularFileCapture::Unsupported { file_kind });
            }
        };
        let value = read(&mut opened.file, opened.total_bytes)?;
        interrupted(cancel)?;
        if !self.verify_workspace_regular_unchanged(&opened)? {
            return Ok(RegularFileCapture::Changed);
        }
        Ok(RegularFileCapture::Ready(RegularFileSnapshot {
            version: opened.version,
            bytes: opened.total_bytes,
            value,
        }))
    }

    fn capture_file_range<F: FnOnce()>(
        &self,
        path: &WorkspacePath,
        offset: u64,
        limit: usize,
        expected_version: Option<&str>,
        cancel: &AtomicBool,
        before_post_check: F,
    ) -> io::Result<FileRangeCapture> {
        validate_limit(limit)?;
        let mut opened = match self.open_workspace_regular(path, cancel)? {
            WorkspaceOpenOutcome::Opened(opened) => opened,
            WorkspaceOpenOutcome::Absent => return Ok(FileRangeCapture::Absent),
            WorkspaceOpenOutcome::Changed { directory, name } => {
                let target = directory.anchors.last().expect("file parent anchor");
                return self.workspace_changed_outcome(&directory, path, target, &name, None);
            }
            WorkspaceOpenOutcome::Unsupported { file_kind } => {
                return Ok(FileRangeCapture::Unsupported { file_kind });
            }
        };

        if expected_version.is_some_and(|expected| expected != opened.version) {
            return Ok(FileRangeCapture::VersionMismatch {
                current_version: opened.version,
                total_bytes: opened.total_bytes,
            });
        }

        let slice =
            read_range_and_mime(&mut opened.file, opened.total_bytes, offset, limit, cancel)?;
        before_post_check();
        interrupted(cancel)?;

        let unchanged = self.verify_workspace_regular_unchanged(&opened)?;
        let Some((data, mime_type)) = slice.filter(|_| unchanged) else {
            let target = opened.directory.anchors.last().expect("file parent anchor");
            return self.workspace_changed_outcome(
                &opened.directory,
                path,
                target,
                &opened.name,
                Some(&opened.version),
            );
        };

        let bytes_read = data.len() as u64;
        let eof = offset.saturating_add(bytes_read) >= opened.total_bytes;
        Ok(FileRangeCapture::Ready(FileRangeSlice {
            data,
            offset,
            bytes_read,
            total_bytes: opened.total_bytes,
            eof,
            version: opened.version,
            mime_type,
        }))
    }

    fn workspace_changed_outcome(
        &self,
        directory: &Self,
        path: &WorkspacePath,
        target: &Anchor,
        name: &std::ffi::OsStr,
        previous_version: Option<&str>,
    ) -> io::Result<FileRangeCapture> {
        let current = match target.directory.symlink_metadata(name) {
            Ok(value) => value,
            Err(reason) if reason.kind() == io::ErrorKind::NotFound => {
                directory.validate_inner()?;
                return Ok(FileRangeCapture::Absent);
            }
            Err(reason) => return Err(reason),
        };
        directory.validate_inner()?;
        self.validate_inner()?;
        let kind = cap_file_kind(&current);
        if kind != FileKind::File {
            return Ok(FileRangeCapture::Unsupported { file_kind: kind });
        }
        let total_bytes = current.len();
        let current_version = self.file_range_version(directory, path, &current)?;
        if previous_version.is_some_and(|prev| prev == current_version) {
            return Err(error("files_changed"));
        }
        Ok(FileRangeCapture::VersionMismatch {
            current_version,
            total_bytes,
        })
    }

    fn file_range_version(
        &self,
        directory: &Self,
        path: &WorkspacePath,
        metadata: &Metadata,
    ) -> io::Result<String> {
        Ok(content_digest(
            &serde_json::to_vec(&(
                "range-v1",
                self.directory_identity(),
                directory.directory_identity(),
                path,
                metadata.dev(),
                metadata.ino(),
                metadata.len(),
                time(metadata.created().ok()),
                time(metadata.modified().ok()),
            ))
            .map_err(io::Error::other)?,
        ))
    }
}

fn open_external_regular(path: &Path, cancel: &AtomicBool) -> io::Result<ExternalOpenOutcome> {
    interrupted(cancel)?;
    if !path.is_absolute() {
        return Err(error("files_invalid_path"));
    }

    let target_path = match inspect_external_target(path)? {
        ExternalTarget::Absent => return Ok(ExternalOpenOutcome::Absent),
        ExternalTarget::Unsupported { file_kind } => {
            return Ok(ExternalOpenOutcome::Unsupported { file_kind });
        }
        ExternalTarget::Regular { canonical_path } => canonical_path,
    };

    let mut open_options = std::fs::OpenOptions::new();
    open_options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        open_options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let file = match open_options.open(&target_path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(ExternalOpenOutcome::Absent);
        }
        #[cfg(unix)]
        Err(err) if err.raw_os_error() == Some(libc::ELOOP) => {
            return Ok(ExternalOpenOutcome::Changed);
        }
        Err(err) => return Err(err),
    };
    let before = file.metadata()?;
    if !before.is_file() {
        return Ok(ExternalOpenOutcome::Unsupported {
            file_kind: if before.is_dir() {
                FileKind::Directory
            } else {
                FileKind::Other
            },
        });
    }

    let total_bytes = before.len();
    let version = external_file_range_version(&target_path, &before)?;
    Ok(ExternalOpenOutcome::Opened(Box::new(
        OpenedExternalRegular {
            target_path,
            file,
            before,
            total_bytes,
            version,
        },
    )))
}

fn verify_external_regular_unchanged(
    path: &Path,
    opened: &OpenedExternalRegular,
) -> io::Result<bool> {
    let after = opened.file.metadata()?;
    let current_target = inspect_external_target(path)?;
    match &current_target {
        ExternalTarget::Regular { canonical_path } if canonical_path == &opened.target_path => {
            match std::fs::symlink_metadata(canonical_path) {
                Ok(current_meta) => Ok(same_std_version(&opened.before, &after)
                    && same_std_version(&opened.before, &current_meta)),
                Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
                Err(err) => Err(err),
            }
        }
        _ => Ok(false),
    }
}

fn capture_external_regular<T, F>(
    path: &Path,
    cancel: &AtomicBool,
    read: F,
) -> io::Result<RegularFileCapture<T>>
where
    F: FnOnce(&mut std::fs::File, u64) -> io::Result<T>,
{
    let mut opened = match open_external_regular(path, cancel)? {
        ExternalOpenOutcome::Opened(opened) => opened,
        ExternalOpenOutcome::Absent => return Ok(RegularFileCapture::Absent),
        ExternalOpenOutcome::Changed => return Ok(RegularFileCapture::Changed),
        ExternalOpenOutcome::Unsupported { file_kind } => {
            return Ok(RegularFileCapture::Unsupported { file_kind });
        }
    };
    let value = read(&mut opened.file, opened.total_bytes)?;
    interrupted(cancel)?;
    if !verify_external_regular_unchanged(path, &opened)? {
        return Ok(RegularFileCapture::Changed);
    }
    Ok(RegularFileCapture::Ready(RegularFileSnapshot {
        version: opened.version,
        bytes: opened.total_bytes,
        value,
    }))
}

fn capture_external_file_range<F: FnOnce()>(
    path: &Path,
    offset: u64,
    limit: usize,
    expected_version: Option<&str>,
    cancel: &AtomicBool,
    before_post_check: F,
) -> io::Result<FileRangeCapture> {
    validate_limit(limit)?;
    let mut opened = match open_external_regular(path, cancel)? {
        ExternalOpenOutcome::Opened(opened) => opened,
        ExternalOpenOutcome::Absent => return Ok(FileRangeCapture::Absent),
        ExternalOpenOutcome::Changed => return external_changed_outcome(path, None),
        ExternalOpenOutcome::Unsupported { file_kind } => {
            return Ok(FileRangeCapture::Unsupported { file_kind });
        }
    };

    if expected_version.is_some_and(|expected| expected != opened.version) {
        return Ok(FileRangeCapture::VersionMismatch {
            current_version: opened.version,
            total_bytes: opened.total_bytes,
        });
    }

    let slice = read_range_and_mime(&mut opened.file, opened.total_bytes, offset, limit, cancel)?;
    before_post_check();
    interrupted(cancel)?;

    let path_unchanged = verify_external_regular_unchanged(path, &opened)?;
    let Some((data, mime_type)) = slice.filter(|_| path_unchanged) else {
        return external_changed_outcome(path, Some(&opened.version));
    };

    let bytes_read = data.len() as u64;
    let eof = offset.saturating_add(bytes_read) >= opened.total_bytes;
    Ok(FileRangeCapture::Ready(FileRangeSlice {
        data,
        offset,
        bytes_read,
        total_bytes: opened.total_bytes,
        eof,
        version: opened.version,
        mime_type,
    }))
}

fn inspect_external_target(path: &Path) -> io::Result<ExternalTarget> {
    let link_meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(ExternalTarget::Absent),
        Err(err) => return Err(err),
    };
    if link_meta.file_type().is_symlink() {
        match std::fs::metadata(path) {
            Ok(meta) if meta.is_dir() => Ok(ExternalTarget::Unsupported {
                file_kind: FileKind::Directory,
            }),
            Ok(meta) if meta.is_file() => match dunce::canonicalize(path) {
                Ok(canonical_path) => Ok(ExternalTarget::Regular { canonical_path }),
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    Ok(ExternalTarget::Unsupported {
                        file_kind: FileKind::Symlink,
                    })
                }
                Err(err) => Err(err),
            },
            Ok(_) => Ok(ExternalTarget::Unsupported {
                file_kind: FileKind::Other,
            }),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(ExternalTarget::Unsupported {
                file_kind: FileKind::Symlink,
            }),
            Err(err) => Err(err),
        }
    } else if link_meta.is_dir() {
        Ok(ExternalTarget::Unsupported {
            file_kind: FileKind::Directory,
        })
    } else if link_meta.is_file() {
        Ok(ExternalTarget::Regular {
            canonical_path: dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()),
        })
    } else {
        Ok(ExternalTarget::Unsupported {
            file_kind: FileKind::Other,
        })
    }
}

fn external_changed_outcome(
    path: &Path,
    previous_version: Option<&str>,
) -> io::Result<FileRangeCapture> {
    let canonical_path = match inspect_external_target(path)? {
        ExternalTarget::Absent => return Ok(FileRangeCapture::Absent),
        ExternalTarget::Unsupported { file_kind } => {
            return Ok(FileRangeCapture::Unsupported { file_kind });
        }
        ExternalTarget::Regular { canonical_path } => canonical_path,
    };
    let meta = match std::fs::symlink_metadata(&canonical_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(FileRangeCapture::Absent),
        Err(err) => return Err(err),
    };
    if meta.file_type().is_symlink() {
        return Ok(FileRangeCapture::Unsupported {
            file_kind: FileKind::Symlink,
        });
    }
    if !meta.is_file() {
        return Ok(FileRangeCapture::Unsupported {
            file_kind: if meta.is_dir() {
                FileKind::Directory
            } else {
                FileKind::Other
            },
        });
    }
    let total_bytes = meta.len();
    let current_version = external_file_range_version(&canonical_path, &meta)?;
    if previous_version.is_some_and(|prev| prev == current_version) {
        return Err(error("files_changed"));
    }
    Ok(FileRangeCapture::VersionMismatch {
        current_version,
        total_bytes,
    })
}

fn validate_limit(limit: usize) -> io::Result<()> {
    if limit == 0 || limit > MAX_RANGE_BYTES {
        return Err(error("files_invalid_range"));
    }
    Ok(())
}

fn cap_file_kind(meta: &Metadata) -> FileKind {
    if meta.file_type().is_symlink() {
        FileKind::Symlink
    } else if meta.is_dir() {
        FileKind::Directory
    } else if meta.is_file() {
        FileKind::File
    } else {
        FileKind::Other
    }
}

fn read_exact_bounded<R: Read>(
    reader: &mut R,
    len: usize,
    cancel: &AtomicBool,
) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::with_capacity(len);
    let mut buffer = [0_u8; 8192];
    let mut limited = reader.take(len as u64);
    while limited.limit() != 0 {
        interrupted(cancel)?;
        let count = match limited.read(&mut buffer) {
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        };
        if count == 0 {
            return Ok(None);
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
    Ok(Some(bytes))
}

fn read_range_and_mime<F: Read + Seek>(
    file: &mut F,
    total_bytes: u64,
    offset: u64,
    limit: usize,
    cancel: &AtomicBool,
) -> io::Result<Option<(Vec<u8>, String)>> {
    if total_bytes == 0 {
        return Ok(Some((Vec::new(), DEFAULT_BINARY_MIME.to_owned())));
    }
    let sniff_len = total_bytes.min(MIME_SNIFF_BYTES as u64) as usize;
    if offset >= total_bytes {
        let Some(header) = read_exact_bounded(file, sniff_len, cancel)? else {
            return Ok(None);
        };
        let mime_type = sniff_range_mime(&header).to_owned();
        return Ok(Some((Vec::new(), mime_type)));
    }
    let to_read = (total_bytes - offset).min(limit as u64) as usize;
    if offset == 0 && to_read >= sniff_len {
        let Some(data) = read_exact_bounded(file, to_read, cancel)? else {
            return Ok(None);
        };
        let mime_type = sniff_range_mime(&data[..sniff_len]).to_owned();
        return Ok(Some((data, mime_type)));
    }
    let Some(header) = read_exact_bounded(file, sniff_len, cancel)? else {
        return Ok(None);
    };
    let mime_type = sniff_range_mime(&header).to_owned();
    let end = offset.saturating_add(to_read as u64);
    if end <= sniff_len as u64 {
        let start = offset as usize;
        return Ok(Some((header[start..start + to_read].to_vec(), mime_type)));
    }
    file.seek(SeekFrom::Start(offset))?;
    let Some(data) = read_exact_bounded(file, to_read, cancel)? else {
        return Ok(None);
    };
    Ok(Some((data, mime_type)))
}

fn sniff_range_mime(header: &[u8]) -> &'static str {
    maka_agent_facts::attachment::sniff_mime(header).unwrap_or(DEFAULT_BINARY_MIME)
}

fn external_file_range_version(
    canonical_path: &Path,
    meta: &std::fs::Metadata,
) -> io::Result<String> {
    #[cfg(unix)]
    let file_id = Some((
        std::os::unix::fs::MetadataExt::dev(meta),
        std::os::unix::fs::MetadataExt::ino(meta),
    ));
    #[cfg(not(unix))]
    let file_id: Option<(u64, u64)> = None;

    Ok(content_digest(
        &serde_json::to_vec(&(
            "range-v1",
            canonical_path.to_string_lossy(),
            file_id,
            meta.len(),
            std_time(meta.created().ok()),
            std_time(meta.modified().ok()),
        ))
        .map_err(io::Error::other)?,
    ))
}

fn same_std_version(left: &std::fs::Metadata, right: &std::fs::Metadata) -> bool {
    if !left.is_file() || !right.is_file() || left.len() != right.len() {
        return false;
    }
    #[cfg(unix)]
    {
        if std::os::unix::fs::MetadataExt::dev(left) != std::os::unix::fs::MetadataExt::dev(right)
            || std::os::unix::fs::MetadataExt::ino(left)
                != std::os::unix::fs::MetadataExt::ino(right)
        {
            return false;
        }
    }
    same_std_time(left.modified(), right.modified())
        && same_std_time(left.created(), right.created())
}

fn same_std_time(
    left: io::Result<std::time::SystemTime>,
    right: io::Result<std::time::SystemTime>,
) -> bool {
    match (left, right) {
        (Ok(a), Ok(b)) => a == b,
        (Err(_), Err(_)) => true,
        _ => false,
    }
}

fn std_time(value: Option<std::time::SystemTime>) -> Option<(u64, u32)> {
    value
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn open_test_dir(temp: &tempfile::TempDir) -> (PathBuf, Directory) {
        let root = dunce::canonicalize(temp.path()).unwrap();
        let workspace = root.join("ws");
        let private = root.join("private");
        let control = root.join("control");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&private).unwrap();
        fs::create_dir_all(&control).unwrap();
        let (workspace, identity) = crate::directory::capture(&workspace).unwrap();
        let cancel = AtomicBool::new(false);
        let dir = Directory::open(
            &workspace, &identity, &private, &control, None, None, &cancel,
        )
        .unwrap();
        (workspace, dir)
    }

    #[test]
    fn sequential_range_reads_reconstruct_pdf_and_preserve_mime_at_all_offsets() {
        let temp = tempfile::tempdir().unwrap();
        let (workspace, dir) = open_test_dir(&temp);
        let cancel = AtomicBool::new(false);

        let mut payload = b"%PDF-1.7\n".to_vec();
        for i in 0..4096_u32 {
            payload.extend_from_slice(&i.to_le_bytes());
        }
        let total = payload.len() as u64;
        fs::write(workspace.join("doc.pdf"), &payload).unwrap();
        let wp = WorkspacePath::from_path(Path::new("doc.pdf")).unwrap();

        let mut reconstructed = Vec::new();
        let mut offset = 0_u64;
        let mut pinned_version: Option<String> = None;
        loop {
            let capture = dir
                .read_permitted_file_range(
                    &wp,
                    offset,
                    500,
                    pinned_version.as_deref(),
                    None,
                    &cancel,
                )
                .unwrap();
            let FileRangeCapture::Ready(slice) = capture else {
                panic!("expected Ready, got {capture:?}");
            };
            assert_eq!(slice.offset, offset);
            assert_eq!(slice.total_bytes, total);
            assert_eq!(slice.bytes_read, slice.data.len() as u64);
            assert_eq!(slice.mime_type, "application/pdf");
            assert!(slice.version.starts_with("sha256:"));
            assert_eq!(slice.version.len(), 71);
            if let Some(ref expected) = pinned_version {
                assert_eq!(&slice.version, expected);
            } else {
                pinned_version = Some(slice.version.clone());
            }
            reconstructed.extend_from_slice(&slice.data);
            offset += slice.bytes_read;
            if slice.eof {
                assert_eq!(offset, total);
                break;
            }
            assert_eq!(slice.bytes_read, 500);
        }
        assert_eq!(reconstructed, payload);

        // Reading at or beyond EOF returns empty data with eof=true and consistent MIME.
        for past in [total, total + 1024] {
            let capture = dir
                .read_permitted_file_range(&wp, past, 256, pinned_version.as_deref(), None, &cancel)
                .unwrap();
            let FileRangeCapture::Ready(slice) = capture else {
                panic!("expected Ready past EOF, got {capture:?}");
            };
            assert!(slice.data.is_empty());
            assert_eq!(slice.offset, past);
            assert_eq!(slice.bytes_read, 0);
            assert_eq!(slice.total_bytes, total);
            assert!(slice.eof);
            assert_eq!(slice.mime_type, "application/pdf");
            assert_eq!(Some(slice.version), pinned_version);
        }

        // Small initial limit (< 5 bytes) still sniffs PDF header accurately.
        let tiny = dir
            .read_permitted_file_range(&wp, 0, 2, pinned_version.as_deref(), None, &cancel)
            .unwrap();
        let FileRangeCapture::Ready(slice) = tiny else {
            panic!("expected Ready for tiny limit, got {tiny:?}");
        };
        assert_eq!(slice.data, b"%P");
        assert_eq!(slice.mime_type, "application/pdf");
        assert!(!slice.eof);
    }

    #[test]
    fn mime_sniffing_handles_images_unknown_binary_and_empty_files() {
        let temp = tempfile::tempdir().unwrap();
        let (workspace, dir) = open_test_dir(&temp);
        let cancel = AtomicBool::new(false);

        let png = [
            0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', 0, 0, 0, 13, b'I', b'H', b'D', b'R',
            1, 2, 3, 4,
        ];
        let unknown = [0x00, 0x01, 0x02, 0x03, 0xfe, 0xff, 0xaa, 0xbb];
        fs::write(workspace.join("pic.png"), png).unwrap();
        fs::write(workspace.join("blob.bin"), unknown).unwrap();
        fs::write(workspace.join("empty.bin"), []).unwrap();

        let png_path = WorkspacePath::from_path(Path::new("pic.png")).unwrap();
        let FileRangeCapture::Ready(slice) = dir
            .read_permitted_file_range(&png_path, 12, 4, None, None, &cancel)
            .unwrap()
        else {
            panic!("expected Ready for png");
        };
        assert_eq!(slice.mime_type, "image/png");
        assert_eq!(slice.data, b"IHDR");

        let bin_path = WorkspacePath::from_path(Path::new("blob.bin")).unwrap();
        let FileRangeCapture::Ready(slice) = dir
            .read_permitted_file_range(&bin_path, 4, 4, None, None, &cancel)
            .unwrap()
        else {
            panic!("expected Ready for unknown binary");
        };
        assert_eq!(slice.mime_type, "application/octet-stream");
        assert_eq!(slice.data, [0xfe, 0xff, 0xaa, 0xbb]);
        assert!(slice.eof);

        let empty_path = WorkspacePath::from_path(Path::new("empty.bin")).unwrap();
        let FileRangeCapture::Ready(slice) = dir
            .read_permitted_file_range(&empty_path, 0, 16, None, None, &cancel)
            .unwrap()
        else {
            panic!("expected Ready for empty file");
        };
        assert_eq!(slice.mime_type, "application/octet-stream");
        assert!(slice.data.is_empty());
        assert_eq!(slice.total_bytes, 0);
        assert!(slice.eof);
    }

    #[test]
    fn modification_between_chunks_and_mid_read_returns_version_mismatch() {
        let temp = tempfile::tempdir().unwrap();
        let (workspace, dir) = open_test_dir(&temp);
        let cancel = AtomicBool::new(false);
        let file_path = workspace.join("report.pdf");
        fs::write(&file_path, b"%PDF-1.7\ninitial-body-v1").unwrap();
        let wp = WorkspacePath::from_path(Path::new("report.pdf")).unwrap();

        let FileRangeCapture::Ready(first) = dir
            .read_permitted_file_range(&wp, 0, 8, None, None, &cancel)
            .unwrap()
        else {
            panic!("expected Ready");
        };

        // Inter-chunk mutation: rewrite file with new length and content.
        let updated = b"%PDF-1.7\nmodified-body-v2-longer";
        fs::write(&file_path, updated).unwrap();
        let mismatch = dir
            .read_permitted_file_range(&wp, 8, 8, Some(&first.version), None, &cancel)
            .unwrap();
        let FileRangeCapture::VersionMismatch {
            current_version,
            total_bytes,
        } = mismatch
        else {
            panic!("expected VersionMismatch, got {mismatch:?}");
        };
        assert_ne!(current_version, first.version);
        assert_eq!(total_bytes, updated.len() as u64);

        // Cross-platform mid-read mutation: overwrite in place while the read handle is open.
        let in_place_replacement = b"%PDF-1.7\noverwritten-mid-read-v3-longer";
        let mid_read = dir
            .capture_file_range(&wp, 0, 16, Some(&current_version), &cancel, || {
                fs::write(&file_path, in_place_replacement).unwrap();
            })
            .unwrap();
        let FileRangeCapture::VersionMismatch {
            current_version: after_mid,
            total_bytes: after_total,
        } = mid_read
        else {
            panic!("expected VersionMismatch on mid-read in-place mutation, got {mid_read:?}");
        };
        assert_ne!(after_mid, current_version);
        assert_eq!(after_total, in_place_replacement.len() as u64);

        // Unix-only atomic rename replacement (inode swap) while the read handle is open.
        #[cfg(unix)]
        {
            let atomic_replacement = b"%PDF-1.7\nreplaced-mid-read-v4-even-longer";
            let mid_rename = dir
                .capture_file_range(&wp, 0, 16, Some(&after_mid), &cancel, || {
                    let tmp = workspace.join("report.pdf.tmp");
                    fs::write(&tmp, atomic_replacement).unwrap();
                    fs::rename(&tmp, &file_path).unwrap();
                })
                .unwrap();
            let FileRangeCapture::VersionMismatch {
                current_version: after_rename,
                total_bytes: after_rename_total,
            } = mid_rename
            else {
                panic!("expected VersionMismatch on mid-read rename, got {mid_rename:?}");
            };
            assert_ne!(after_rename, after_mid);
            assert_eq!(after_rename_total, atomic_replacement.len() as u64);
        }
    }

    #[test]
    fn enforces_limit_bounds_absent_unsupported_and_large_sparse_seek() {
        let temp = tempfile::tempdir().unwrap();
        let (workspace, dir) = open_test_dir(&temp);
        let cancel = AtomicBool::new(false);

        fs::write(workspace.join("small.bin"), b"hello").unwrap();
        fs::create_dir(workspace.join("subdir")).unwrap();
        let small = WorkspacePath::from_path(Path::new("small.bin")).unwrap();
        let missing = WorkspacePath::from_path(Path::new("missing.bin")).unwrap();
        let subdir = WorkspacePath::from_path(Path::new("subdir")).unwrap();

        // Invalid limits: 0 and > MAX_RANGE_BYTES.
        for bad_limit in [0, MAX_RANGE_BYTES + 1] {
            let err = dir
                .read_permitted_file_range(&small, 0, bad_limit, None, None, &cancel)
                .unwrap_err();
            assert_eq!(err.to_string(), "files_invalid_range");
        }

        // Absent and directory.
        assert_eq!(
            dir.read_permitted_file_range(&missing, 0, 64, None, None, &cancel)
                .unwrap(),
            FileRangeCapture::Absent
        );
        assert_eq!(
            dir.read_permitted_file_range(&subdir, 0, 64, None, None, &cancel)
                .unwrap(),
            FileRangeCapture::Unsupported {
                file_kind: FileKind::Directory,
            }
        );

        // Large sparse 80 MiB PDF: seeking past 64 MiB reads only the slice without buffering.
        let sparse_path = workspace.join("sparse.pdf");
        let marker_offset = 70 * 1024 * 1024_u64;
        let sparse_total = 80 * 1024 * 1024_u64;
        {
            let mut f = fs::File::create(&sparse_path).unwrap();
            f.write_all(b"%PDF-1.7\n").unwrap();
            f.seek(SeekFrom::Start(marker_offset)).unwrap();
            f.write_all(b"PAGE_MARKER_70MB").unwrap();
            f.set_len(sparse_total).unwrap();
        }
        let sparse = WorkspacePath::from_path(Path::new("sparse.pdf")).unwrap();
        let FileRangeCapture::Ready(slice) = dir
            .read_permitted_file_range(&sparse, marker_offset, 16, None, None, &cancel)
            .unwrap()
        else {
            panic!("expected Ready for large sparse PDF");
        };
        assert_eq!(slice.data, b"PAGE_MARKER_70MB");
        assert_eq!(slice.mime_type, "application/pdf");
        assert_eq!(slice.total_bytes, sparse_total);
        assert!(!slice.eof);
    }

    #[test]
    fn enforces_read_policy_path_escape_and_symlink_boundaries() {
        let temp = tempfile::tempdir().unwrap();
        let (workspace, dir) = open_test_dir(&temp);
        let cancel = AtomicBool::new(false);

        let outside = temp.path().join("outside.pdf");
        fs::write(&outside, b"%PDF-1.7\noutside-secret").unwrap();
        fs::write(workspace.join("secret.pdf"), b"%PDF-1.7\nworkspace-secret").unwrap();

        // Path traversal rejected.
        let traversal = WorkspacePath {
            bytes_base64: base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                b"../outside.pdf",
            ),
        };
        let err = dir
            .read_permitted_file_range(&traversal, 0, 64, None, None, &cancel)
            .unwrap_err();
        assert_eq!(err.to_string(), "files_invalid_path");

        // Symlink inside workspace pointing outside is rejected as Unsupported(Symlink).
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, workspace.join("escape.pdf")).unwrap();
            let link = WorkspacePath::from_path(Path::new("escape.pdf")).unwrap();
            assert_eq!(
                dir.read_permitted_file_range(&link, 0, 64, None, None, &cancel)
                    .unwrap(),
                FileRangeCapture::Unsupported {
                    file_kind: FileKind::Symlink,
                }
            );
        }

        // Symlink parent directory escaping workspace is rejected.
        #[cfg(unix)]
        {
            let outside_dir = temp.path().join("outside_dir");
            fs::create_dir(&outside_dir).unwrap();
            fs::write(outside_dir.join("nested.pdf"), b"%PDF-1.7\nnested").unwrap();
            std::os::unix::fs::symlink(&outside_dir, workspace.join("linked_dir")).unwrap();
            let linked_nested =
                WorkspacePath::from_path(Path::new("linked_dir/nested.pdf")).unwrap();
            assert!(
                dir.read_permitted_file_range(&linked_nested, 0, 64, None, None, &cancel)
                    .is_err()
            );
        }

        // Excluded .git metadata inside workspace is rejected even with raw wire bytes.
        fs::create_dir(workspace.join(".git")).unwrap();
        fs::write(workspace.join(".git/HEAD"), b"ref: refs/heads/main\n").unwrap();
        let git_head = WorkspacePath {
            bytes_base64: base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                b".git/HEAD",
            ),
        };
        let err = dir
            .read_permitted_file_range(&git_head, 0, 64, None, None, &cancel)
            .unwrap_err();
        assert!(
            matches!(
                err.to_string().as_str(),
                "files_invalid_path" | "files_private"
            ),
            "unexpected error for .git/HEAD: {err}"
        );

        // Pre-cancelled operation returns files_cancelled.
        let cancelled = AtomicBool::new(true);
        let secret = WorkspacePath::from_path(Path::new("secret.pdf")).unwrap();
        let err = dir
            .read_permitted_file_range(&secret, 0, 64, None, None, &cancelled)
            .unwrap_err();
        assert_eq!(err.to_string(), "files_cancelled");

        // Sandbox deny rule rejects workspace read with files_private.
        let policy = maka_sandbox::filesystem::Policy {
            default: maka_sandbox::filesystem::Access::Deny,
            rules: vec![
                maka_sandbox::filesystem::Rule::subtree(
                    &workspace,
                    maka_sandbox::filesystem::Access::Read,
                ),
                maka_sandbox::filesystem::Rule::exact(
                    workspace.join("secret.pdf"),
                    maka_sandbox::filesystem::Access::Deny,
                ),
            ],
            deny_globs: vec![],
        }
        .compile()
        .unwrap();
        let err = dir
            .read_permitted_file_range(&secret, 0, 64, None, Some(&policy), &cancel)
            .unwrap_err();
        assert_eq!(err.to_string(), "files_private");
    }

    #[test]
    fn external_range_read_supports_chunks_version_mismatch_and_bounds() {
        let temp = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let ext_file = temp.path().join("external.pdf");
        fs::write(&ext_file, b"%PDF-1.7\nexternal-content").unwrap();

        // Relative path rejected.
        let err =
            Directory::read_external_file_range(Path::new("relative.pdf"), 0, 16, None, &cancel)
                .unwrap_err();
        assert_eq!(err.to_string(), "files_invalid_path");

        // Invalid limit rejected.
        let err = Directory::read_external_file_range(&ext_file, 0, 0, None, &cancel).unwrap_err();
        assert_eq!(err.to_string(), "files_invalid_range");

        // Sequential chunk read.
        let FileRangeCapture::Ready(first) =
            Directory::read_external_file_range(&ext_file, 0, 9, None, &cancel).unwrap()
        else {
            panic!("expected Ready");
        };
        assert_eq!(first.data, b"%PDF-1.7\n");
        assert_eq!(first.mime_type, "application/pdf");
        assert!(!first.eof);

        let FileRangeCapture::Ready(second) =
            Directory::read_external_file_range(&ext_file, 9, 64, Some(&first.version), &cancel)
                .unwrap()
        else {
            panic!("expected Ready");
        };
        assert_eq!(second.data, b"external-content");
        assert_eq!(second.mime_type, "application/pdf");
        assert!(second.eof);

        // Cross-platform mid-read change: overwrite in place while the read handle is open.
        let new_bytes = b"%PDF-1.7\nexternal-overwritten-content-v2";
        let mid =
            capture_external_file_range(&ext_file, 0, 16, Some(&first.version), &cancel, || {
                fs::write(&ext_file, new_bytes).unwrap();
            })
            .unwrap();
        let FileRangeCapture::VersionMismatch {
            current_version,
            total_bytes,
        } = mid
        else {
            panic!("expected VersionMismatch, got {mid:?}");
        };
        assert_ne!(current_version, first.version);
        assert_eq!(total_bytes, new_bytes.len() as u64);

        // Unix-only atomic rename replacement (inode swap) while the read handle is open.
        #[cfg(unix)]
        {
            let renamed_bytes = b"%PDF-1.7\nexternal-renamed-content-v3-longer";
            let mid_rename = capture_external_file_range(
                &ext_file,
                0,
                16,
                Some(&current_version),
                &cancel,
                || {
                    let tmp = temp.path().join("external.pdf.tmp");
                    fs::write(&tmp, renamed_bytes).unwrap();
                    fs::rename(&tmp, &ext_file).unwrap();
                },
            )
            .unwrap();
            let FileRangeCapture::VersionMismatch {
                current_version: after_rename,
                total_bytes: after_rename_total,
            } = mid_rename
            else {
                panic!("expected VersionMismatch on rename, got {mid_rename:?}");
            };
            assert_ne!(after_rename, current_version);
            assert_eq!(after_rename_total, renamed_bytes.len() as u64);
        }

        // Directory and absent paths.
        assert_eq!(
            Directory::read_external_file_range(temp.path(), 0, 16, None, &cancel).unwrap(),
            FileRangeCapture::Unsupported {
                file_kind: FileKind::Directory,
            }
        );
        assert_eq!(
            Directory::read_external_file_range(
                &temp.path().join("does-not-exist.pdf"),
                0,
                16,
                None,
                &cancel
            )
            .unwrap(),
            FileRangeCapture::Absent
        );
    }

    #[test]
    fn regular_file_helpers_enforce_policy_and_read_workspace_and_external() {
        let temp = tempfile::tempdir().unwrap();
        let (workspace, dir) = open_test_dir(&temp);
        let cancel = AtomicBool::new(false);
        fs::create_dir_all(workspace.join("secret")).unwrap();
        fs::write(workspace.join("public.bin"), b"visible-bytes").unwrap();
        fs::write(workspace.join("secret/hidden.bin"), b"secret-bytes").unwrap();
        let external = temp.path().join("external.bin");
        fs::write(&external, b"external-bytes").unwrap();

        let policy = maka_sandbox::filesystem::Policy {
            default: maka_sandbox::filesystem::Access::Deny,
            rules: vec![
                maka_sandbox::filesystem::Rule::subtree(
                    &workspace,
                    maka_sandbox::filesystem::Access::Read,
                ),
                maka_sandbox::filesystem::Rule::subtree(
                    workspace.join("secret"),
                    maka_sandbox::filesystem::Access::Deny,
                ),
            ],
            deny_globs: Vec::new(),
        }
        .compile()
        .unwrap();

        let allowed = WorkspacePath::from_bytes(b"public.bin").unwrap();
        let ws = dir
            .read_permitted_regular_file(&allowed, Some(&policy), &cancel, |file, len| {
                let mut buf = Vec::new();
                file.read_to_end(&mut buf)?;
                Ok((buf, len))
            })
            .unwrap();
        match ws {
            RegularFileCapture::Ready(snap) => {
                assert_eq!(snap.bytes, 13);
                assert_eq!(snap.value.0, b"visible-bytes");
            }
            other => panic!("expected Ready, got {other:?}"),
        }

        let denied = WorkspacePath::from_bytes(b"secret/hidden.bin").unwrap();
        let err = dir
            .read_permitted_regular_file(&denied, Some(&policy), &cancel, |_, _| Ok(()))
            .unwrap_err();
        assert_eq!(err.to_string(), "files_private");

        let ext = Directory::read_external_regular_file(&external, &cancel, |file, _| {
            let mut buf = Vec::new();
            file.read_to_end(&mut buf)?;
            Ok(buf)
        })
        .unwrap();
        match ext {
            RegularFileCapture::Ready(snap) => assert_eq!(snap.value, b"external-bytes"),
            other => panic!("expected Ready, got {other:?}"),
        }

        assert_eq!(
            Directory::read_external_regular_file(
                &temp.path().join("missing.bin"),
                &cancel,
                |_, _| Ok(())
            )
            .unwrap(),
            RegularFileCapture::Absent
        );
    }

    #[cfg(unix)]
    #[test]
    fn fifo_paths_do_not_block_and_return_unsupported_other() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt as _;

        let temp = tempfile::tempdir().unwrap();
        let (workspace, dir) = open_test_dir(&temp);
        let cancel = AtomicBool::new(false);

        let make_fifo = |path: &Path| {
            let c_path = CString::new(path.as_os_str().as_bytes()).unwrap();
            let rc = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
            assert_eq!(rc, 0, "mkfifo failed: {}", io::Error::last_os_error());
        };

        // Workspace FIFO must never block and must return Unsupported(Other).
        let ws_fifo = workspace.join("stream.fifo");
        make_fifo(&ws_fifo);
        let ws_fifo_path = WorkspacePath::from_path(Path::new("stream.fifo")).unwrap();
        assert_eq!(
            dir.read_permitted_file_range(&ws_fifo_path, 0, 64, None, None, &cancel)
                .unwrap(),
            FileRangeCapture::Unsupported {
                file_kind: FileKind::Other,
            }
        );

        // External FIFO (direct and via symlink) must never block and must return Unsupported(Other).
        let ext_fifo = temp.path().join("external.fifo");
        make_fifo(&ext_fifo);
        assert_eq!(
            Directory::read_external_file_range(&ext_fifo, 0, 64, None, &cancel).unwrap(),
            FileRangeCapture::Unsupported {
                file_kind: FileKind::Other,
            }
        );

        let ext_fifo_link = temp.path().join("external-link.fifo");
        std::os::unix::fs::symlink(&ext_fifo, &ext_fifo_link).unwrap();
        assert_eq!(
            Directory::read_external_file_range(&ext_fifo_link, 0, 64, None, &cancel).unwrap(),
            FileRangeCapture::Unsupported {
                file_kind: FileKind::Other,
            }
        );
    }
}
