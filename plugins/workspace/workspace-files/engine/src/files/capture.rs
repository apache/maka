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

//! Shared workspace and Host-local regular-file capture with double-metadata TOCTOU checks.
use super::preview::{same_file, same_version, time};
use super::*;
use cap_fs_ext::MetadataExt;
use cap_std::fs::Metadata;
use maka_agent_facts::artifact::content_digest;
use std::io::Read;

const REGULAR_VERSION_TAG: &str = "range-v1";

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

pub(super) enum CapturedFile<T> {
    Ready {
        value: T,
        version: String,
        total_bytes: u64,
    },
    VersionMismatch {
        current_version: String,
        total_bytes: u64,
    },
    TooLarge {
        bytes: u64,
        max_bytes: u64,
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

impl Directory {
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
        expose(
            self.capture_workspace_file(
                path,
                None,
                None,
                cancel,
                |file, len| read(file, len).map(Some),
                || {},
            )
            .or_else(map_regular_changed_err)
            .map(map_regular_capture),
        )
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
        expose(
            capture_external_file(
                path,
                None,
                None,
                cancel,
                |file, len, _| read(file, len).map(Some),
                || {},
            )
            .or_else(map_regular_changed_err)
            .map(map_regular_capture),
        )
    }

    /// Open and read a regular workspace file under `cap-std` anchors with pre/post TOCTOU checks.
    pub(super) fn capture_workspace_file<T, R, F>(
        &self,
        path: &WorkspacePath,
        expected_version: Option<&str>,
        max_bytes: Option<u64>,
        cancel: &AtomicBool,
        read_fn: R,
        before_post_check: F,
    ) -> io::Result<CapturedFile<T>>
    where
        R: FnOnce(&mut cap_std::fs::File, u64) -> io::Result<Option<T>>,
        F: FnOnce(),
    {
        interrupted(cancel)?;
        let (directory, name) = match self.file_parent(path, cancel) {
            Ok(parent) => parent,
            Err(reason) if reason.kind() == io::ErrorKind::NotFound => {
                return Ok(CapturedFile::Absent);
            }
            Err(reason) => return Err(reason),
        };
        let name = name.as_os_str();
        directory.validate_inner()?;
        let target = directory.anchors.last().expect("file parent anchor");

        let visible = match target.directory.symlink_metadata(name) {
            Ok(value) => value,
            Err(reason) if reason.kind() == io::ErrorKind::NotFound => {
                directory.validate_inner()?;
                return Ok(CapturedFile::Absent);
            }
            Err(reason) => return Err(reason),
        };
        let kind = cap_file_kind(&visible);
        if kind != FileKind::File {
            return Ok(CapturedFile::Unsupported { file_kind: kind });
        }

        let mut file = match target
            .directory
            .open_with(name, crate::workspace::options().read(true))
        {
            Ok(file) => file,
            Err(reason) if reason.kind() == io::ErrorKind::NotFound => {
                directory.validate_inner()?;
                return Ok(CapturedFile::Absent);
            }
            Err(reason) => return Err(reason),
        };
        let before = file.metadata()?;
        if !same_file(&before, &visible) {
            return self.workspace_changed_outcome(&directory, path, target, name, None);
        }

        let total_bytes = before.len();
        let version = self.workspace_file_version(&directory, path, &before)?;
        if expected_version.is_some_and(|expected| expected != version) {
            return Ok(CapturedFile::VersionMismatch {
                current_version: version,
                total_bytes,
            });
        }
        if let Some(limit) = max_bytes
            && total_bytes > limit
        {
            return Ok(CapturedFile::TooLarge {
                bytes: total_bytes,
                max_bytes: limit,
            });
        }

        let value = read_fn(&mut file, total_bytes)?;
        before_post_check();
        interrupted(cancel)?;

        let after = file.metadata()?;
        let visible_after = match target.directory.symlink_metadata(name) {
            Ok(value) => Some(value),
            Err(reason) if reason.kind() == io::ErrorKind::NotFound => None,
            Err(reason) => return Err(reason),
        };
        directory.validate_inner()?;
        self.validate_inner()?;

        let unchanged = visible_after.as_ref().is_some_and(|current| {
            same_version(&before, &after).unwrap_or(false)
                && same_version(&before, current).unwrap_or(false)
        });
        let Some(value) = value.filter(|_| unchanged) else {
            return self.workspace_changed_outcome(&directory, path, target, name, Some(&version));
        };

        Ok(CapturedFile::Ready {
            value,
            version,
            total_bytes,
        })
    }

    fn workspace_changed_outcome<T>(
        &self,
        directory: &Self,
        path: &WorkspacePath,
        target: &Anchor,
        name: &std::ffi::OsStr,
        previous_version: Option<&str>,
    ) -> io::Result<CapturedFile<T>> {
        let current = match target.directory.symlink_metadata(name) {
            Ok(value) => value,
            Err(reason) if reason.kind() == io::ErrorKind::NotFound => {
                directory.validate_inner()?;
                return Ok(CapturedFile::Absent);
            }
            Err(reason) => return Err(reason),
        };
        directory.validate_inner()?;
        self.validate_inner()?;
        let kind = cap_file_kind(&current);
        if kind != FileKind::File {
            return Ok(CapturedFile::Unsupported { file_kind: kind });
        }
        let total_bytes = current.len();
        let current_version = self.workspace_file_version(directory, path, &current)?;
        if previous_version.is_some_and(|prev| prev == current_version) {
            return Err(error("files_changed"));
        }
        Ok(CapturedFile::VersionMismatch {
            current_version,
            total_bytes,
        })
    }

    pub(super) fn workspace_file_version(
        &self,
        directory: &Self,
        path: &WorkspacePath,
        metadata: &Metadata,
    ) -> io::Result<String> {
        Ok(content_digest(
            &serde_json::to_vec(&(
                REGULAR_VERSION_TAG,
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

/// Open and read a Host-local file outside the workspace with `O_NONBLOCK | O_NOFOLLOW` and TOCTOU checks.
pub(super) fn capture_external_file<T, R, F>(
    path: &Path,
    expected_version: Option<&str>,
    max_bytes: Option<u64>,
    cancel: &AtomicBool,
    read_fn: R,
    before_post_check: F,
) -> io::Result<CapturedFile<T>>
where
    R: FnOnce(&mut std::fs::File, u64, &Path) -> io::Result<Option<T>>,
    F: FnOnce(),
{
    interrupted(cancel)?;
    if !path.is_absolute() {
        return Err(error("files_invalid_path"));
    }

    let target_path = match inspect_external_target(path)? {
        ExternalTarget::Absent => return Ok(CapturedFile::Absent),
        ExternalTarget::Unsupported { file_kind } => {
            return Ok(CapturedFile::Unsupported { file_kind });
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
    let mut file = match open_options.open(&target_path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(CapturedFile::Absent),
        #[cfg(unix)]
        Err(err) if err.raw_os_error() == Some(libc::ELOOP) => {
            return external_changed_outcome(path, None);
        }
        Err(err) => return Err(err),
    };
    let before = file.metadata()?;
    if !before.is_file() {
        return Ok(CapturedFile::Unsupported {
            file_kind: if before.is_dir() {
                FileKind::Directory
            } else {
                FileKind::Other
            },
        });
    }

    let total_bytes = before.len();
    let version = external_file_version(&target_path, &before)?;
    if expected_version.is_some_and(|expected| expected != version) {
        return Ok(CapturedFile::VersionMismatch {
            current_version: version,
            total_bytes,
        });
    }
    if let Some(limit) = max_bytes
        && total_bytes > limit
    {
        return Ok(CapturedFile::TooLarge {
            bytes: total_bytes,
            max_bytes: limit,
        });
    }

    let value = read_fn(&mut file, total_bytes, &target_path)?;
    before_post_check();
    interrupted(cancel)?;

    let after = file.metadata()?;
    let current_target = inspect_external_target(path)?;
    let path_unchanged = match &current_target {
        ExternalTarget::Regular { canonical_path } if canonical_path == &target_path => {
            match std::fs::symlink_metadata(canonical_path) {
                Ok(current_meta) => {
                    same_std_version(&before, &after) && same_std_version(&before, &current_meta)
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => false,
                Err(err) => return Err(err),
            }
        }
        _ => false,
    };

    let Some(value) = value.filter(|_| path_unchanged) else {
        return external_changed_outcome(path, Some(&version));
    };

    Ok(CapturedFile::Ready {
        value,
        version,
        total_bytes,
    })
}

pub(super) fn read_exact_bounded<R: Read>(
    reader: &mut R,
    len: usize,
    cancel: &AtomicBool,
) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::with_capacity(len.min(1024 * 1024));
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

fn external_changed_outcome<T>(
    path: &Path,
    previous_version: Option<&str>,
) -> io::Result<CapturedFile<T>> {
    let canonical_path = match inspect_external_target(path)? {
        ExternalTarget::Absent => return Ok(CapturedFile::Absent),
        ExternalTarget::Unsupported { file_kind } => {
            return Ok(CapturedFile::Unsupported { file_kind });
        }
        ExternalTarget::Regular { canonical_path } => canonical_path,
    };
    let meta = match std::fs::symlink_metadata(&canonical_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(CapturedFile::Absent),
        Err(err) => return Err(err),
    };
    if meta.file_type().is_symlink() {
        return Ok(CapturedFile::Unsupported {
            file_kind: FileKind::Symlink,
        });
    }
    if !meta.is_file() {
        return Ok(CapturedFile::Unsupported {
            file_kind: if meta.is_dir() {
                FileKind::Directory
            } else {
                FileKind::Other
            },
        });
    }
    let total_bytes = meta.len();
    let current_version = external_file_version(&canonical_path, &meta)?;
    if previous_version.is_some_and(|prev| prev == current_version) {
        return Err(error("files_changed"));
    }
    Ok(CapturedFile::VersionMismatch {
        current_version,
        total_bytes,
    })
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

pub(super) fn external_file_version(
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
            REGULAR_VERSION_TAG,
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

fn map_regular_changed_err<T>(err: io::Error) -> io::Result<CapturedFile<T>> {
    if err.to_string() == "files_changed" {
        Ok(CapturedFile::VersionMismatch {
            current_version: String::new(),
            total_bytes: 0,
        })
    } else {
        Err(err)
    }
}

fn map_regular_capture<T>(captured: CapturedFile<T>) -> RegularFileCapture<T> {
    match captured {
        CapturedFile::Ready {
            value,
            version,
            total_bytes,
        } => RegularFileCapture::Ready(RegularFileSnapshot {
            version,
            bytes: total_bytes,
            value,
        }),
        CapturedFile::VersionMismatch { .. } | CapturedFile::TooLarge { .. } => {
            RegularFileCapture::Changed
        }
        CapturedFile::Absent => RegularFileCapture::Absent,
        CapturedFile::Unsupported { file_kind } => RegularFileCapture::Unsupported { file_kind },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_test_dir(temp: &tempfile::TempDir) -> (PathBuf, Directory) {
        let root = dunce::canonicalize(temp.path()).unwrap();
        let workspace = root.join("ws");
        let private = root.join("private");
        let control = root.join("control");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&private).unwrap();
        fs::create_dir_all(&control).unwrap();
        let (workspace_dir, identity) = crate::directory::capture(&workspace).unwrap();
        let cancel = AtomicBool::new(false);
        let dir = Directory::open(
            &workspace_dir,
            &identity,
            &private,
            &control,
            None,
            None,
            &cancel,
        )
        .unwrap();
        (workspace, dir)
    }

    #[test]
    fn text_captures_bind_the_range_version_to_the_captured_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let (workspace, dir) = open_test_dir(&temp);
        let cancel = AtomicBool::new(false);
        let path = WorkspacePath::from_bytes(b"sales.csv").unwrap();
        let file = workspace.join("sales.csv");
        let body = "Name,Value\nOne,1\n";
        fs::write(&file, body).unwrap();
        let check = |text, range| {
            let (FileCapture::Ready(text), FileRangeCapture::Ready(range)) = (text, range) else {
                panic!("expected text and range captures");
            };
            assert_eq!(text.digest, content_digest(body.as_bytes()));
            assert_eq!(
                text.version,
                content_digest(format!("{}{}", range.version, text.digest).as_bytes())
            );
            text.version
        };
        let version = check(
            dir.read_file(&path, None, &cancel).unwrap(),
            dir.read_permitted_file_range(&path, 0, 1, None, None, &cancel)
                .unwrap(),
        );
        check(
            Directory::read_external_file(&file, None, false, &cancel).unwrap(),
            Directory::read_external_file_range(&file, 0, 1, None, &cancel).unwrap(),
        );
        let saved = dir
            .save_text(&path, &version, body, None, &cancel)
            .unwrap()
            .unwrap();
        assert_ne!(version, saved);
        assert_eq!(
            saved,
            check(
                dir.read_file(&path, None, &cancel).unwrap(),
                dir.read_permitted_file_range(&path, 0, 1, None, None, &cancel)
                    .unwrap(),
            )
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
}
