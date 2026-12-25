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

//! Bounded single-directory snapshots and native invalidation within a Session workspace.
use crate::{directory::Observation, path::WorkspacePath, worktree::Binding};
use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
use gix::bstr::ByteSlice;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

mod watch;
pub use watch::Watch;
mod candidates;
mod capture;
pub use capture::{RegularFileCapture, RegularFileSnapshot};
mod fuzzy;
mod preview;
pub use preview::{FileCapture, FileContent, FileSnapshot};
mod range;
pub use range::{FileRangeCapture, FileRangeSlice, MAX_RANGE_BASE64_BYTES, MAX_RANGE_BYTES};
mod spreadsheet;
pub use spreadsheet::{
    DEFAULT_SPREADSHEET_PAGE_ROWS, MAX_SPREADSHEET_CELL_CHARS, MAX_SPREADSHEET_COLS,
    MAX_SPREADSHEET_FILE_BYTES, MAX_SPREADSHEET_PAGE_BYTES, MAX_SPREADSHEET_PAGE_ROWS,
    MAX_SPREADSHEET_ROWS, MAX_SPREADSHEET_SHEETS, SpreadsheetCapture, SpreadsheetInvalidReason,
    SpreadsheetPreview, SpreadsheetReadOptions, excel_column_label, format_excel_float,
};

const PAGE_SIZE: usize = 128;
const MAX_PAGE_BYTES: usize = 512 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentFileCursor")]
pub struct FileCursor {
    #[schemars(with = "String")]
    pub directory_identity: Observation,
    pub after: WorkspacePath,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentFilePage")]
pub struct FilePage {
    #[schemars(with = "String")]
    pub directory_identity: Observation,
    pub entries: Vec<FileEntry>,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<FileCursor>")]
    pub next: Option<FileCursor>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentFileEntry")]
pub struct FileEntry {
    pub path: WorkspacePath,
    pub kind: FileKind,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentFileKind")]
pub enum FileKind {
    File,
    Directory,
    Symlink,
    Other,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentFileChange")]
pub enum FileChange {
    Ready {
        #[schemars(with = "String")]
        directory_identity: Observation,
    },
    Changed,
    Unavailable {
        reason: FileUnavailable,
    },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentFileUnavailable")]
pub enum FileUnavailable {
    DirectoryChanged,
}

/// Actual admitted shallow state; no file content or descendant traversal.
#[cfg(target_os = "macos")]
#[derive(Debug, PartialEq, Eq)]
pub struct Snapshot(BTreeMap<Vec<u8>, EntryMetadata>);

#[cfg(target_os = "macos")]
#[derive(Debug, PartialEq, Eq)]
struct EntryMetadata {
    dev: u64,
    ino: u64,
    mode: u32,
    nlink: u64,
    size: u64,
    mtime: i64,
    mtime_nsec: i64,
    ctime: i64,
    ctime_nsec: i64,
}

struct Anchor {
    path: PathBuf,
    directory: Dir,
    identity: Observation,
}
pub struct Directory {
    anchors: Vec<Anchor>,
    relative: PathBuf,
    private_root: PathBuf,
    control: PathBuf,
    managed: bool,
}
impl Directory {
    /// Interpret user-activated Markdown paths on the Host that owns the workspace.
    /// Paths inside the editable workspace resolve to WorkspacePath; paths outside it
    /// (including .git or Host-local paths outside the workspace) resolve to read-only External.
    pub fn resolve_link(
        &self,
        bytes: Vec<u8>,
        home: Option<&Path>,
    ) -> io::Result<crate::path::FileReadPath> {
        use crate::path::FileReadPath;
        #[cfg(windows)]
        let bytes = if bytes.starts_with(b"/") && bytes.get(2) == Some(&b':') {
            bytes[1..].into()
        } else {
            bytes
        };
        let input = if let Some(home) = home {
            if bytes == b"~" {
                home.to_path_buf()
            } else if let Some(rest) = bytes.strip_prefix(b"~/") {
                home.join(
                    gix::path::from_bstring(rest.to_vec())
                        .map_err(|_| error("files_invalid_path"))?,
                )
            } else {
                #[cfg(windows)]
                if let Some(rest) = bytes.strip_prefix(b"~\\") {
                    home.join(
                        gix::path::from_bstring(rest.to_vec())
                            .map_err(|_| error("files_invalid_path"))?,
                    )
                } else {
                    gix::path::from_bstring(bytes).map_err(|_| error("files_invalid_path"))?
                }
                #[cfg(not(windows))]
                {
                    gix::path::from_bstring(bytes).map_err(|_| error("files_invalid_path"))?
                }
            }
        } else {
            gix::path::from_bstring(bytes).map_err(|_| error("files_invalid_path"))?
        };
        let normalized =
            gix::path::normalize(self.root_path().join(input).into(), self.root_path())
                .ok_or_else(|| error("files_invalid_path"))?;
        let path = normalized.as_ref();
        if !path.is_absolute() {
            return Err(error("files_invalid_path"));
        }
        let has_git_segment = |candidate: &Path| {
            candidate.components().any(|p| {
                p.as_os_str()
                    .as_encoded_bytes()
                    .eq_ignore_ascii_case(b".git")
            })
        };
        let workspace = |candidate: &Path| -> io::Result<Option<FileReadPath>> {
            if self.excluded(candidate) || has_git_segment(candidate) {
                return Ok(None);
            }
            crate::scoped::relative_to_captured(
                candidate,
                self.root_path(),
                &self.anchors[0].directory,
            )
            .and_then(|rel| {
                if rel.as_os_str().is_empty() {
                    None
                } else {
                    Some(WorkspacePath::from_path(rel).map(FileReadPath::Workspace))
                }
            })
            .transpose()
        };
        if let Some(relative) = workspace(path)? {
            return Ok(relative);
        }
        // Resolve existing parent aliases (e.g. /tmp -> /private/tmp on macOS) so workspace
        // aliases map back into the workspace; keep missing or root external paths intact so
        // preview/reveal can surface accurate Absent or Directory states instead of failing early.
        let resolved = match (path.parent(), path.file_name()) {
            (Some(parent), Some(name)) => match dunce::canonicalize(parent) {
                Ok(canonical_parent) => canonical_parent.join(name),
                Err(_) => path.to_path_buf(),
            },
            _ => dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()),
        };
        if let Some(relative) = workspace(&resolved)? {
            return Ok(relative);
        }
        Ok(FileReadPath::External {
            absolute: resolved
                .to_str()
                .ok_or_else(|| error("files_invalid_path"))?
                .to_owned(),
        })
    }

    /// Read a Host-local file outside the workspace for read-only user preview.
    /// Follows valid symlinks to files, reports directories/dangling links cleanly,
    /// and short-circuits non-image binary files on the first chunk to avoid buffering huge binaries.
    pub fn read_external_file(
        path: &Path,
        expected_version: Option<&str>,
        image_only: bool,
        cancel: &AtomicBool,
    ) -> io::Result<FileCapture> {
        use maka_agent_facts::artifact::content_digest;
        use std::io::Read;

        interrupted(cancel)?;
        if !path.is_absolute() {
            return Err(error("files_invalid_path"));
        }
        let link_meta = match std::fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(FileCapture::Absent),
            Err(err) => return Err(err),
        };
        let target_path = if link_meta.file_type().is_symlink() {
            match std::fs::metadata(path) {
                Ok(meta) if meta.is_dir() => {
                    return Ok(FileCapture::Unsupported {
                        file_kind: FileKind::Directory,
                    });
                }
                Ok(meta) if meta.is_file() => match dunce::canonicalize(path) {
                    Ok(canonical) => canonical,
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {
                        return Ok(FileCapture::Unsupported {
                            file_kind: FileKind::Symlink,
                        });
                    }
                    Err(err) => return Err(err),
                },
                Ok(_) => {
                    return Ok(FileCapture::Unsupported {
                        file_kind: FileKind::Other,
                    });
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    return Ok(FileCapture::Unsupported {
                        file_kind: FileKind::Symlink,
                    });
                }
                Err(err) => return Err(err),
            }
        } else if link_meta.is_dir() {
            return Ok(FileCapture::Unsupported {
                file_kind: FileKind::Directory,
            });
        } else if link_meta.is_file() {
            dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
        } else {
            return Ok(FileCapture::Unsupported {
                file_kind: FileKind::Other,
            });
        };

        let mut file = match std::fs::File::open(&target_path) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(FileCapture::Absent),
            Err(err) => return Err(err),
        };
        let before = file.metadata()?;
        if !before.is_file() {
            return Ok(FileCapture::Unsupported {
                file_kind: if before.is_dir() {
                    FileKind::Directory
                } else {
                    FileKind::Other
                },
            });
        }

        if image_only && before.len() == 0 {
            return Ok(FileCapture::Binary { bytes: 0 });
        }
        let mut bytes = Vec::new();
        let mut buffer = [0_u8; 8192];
        let mut reader = (&mut file).take(before.len());
        let mut checked_prefix = false;
        while reader.limit() != 0 {
            interrupted(cancel)?;
            let count = reader.read(&mut buffer)?;
            if count == 0 {
                return Ok(FileCapture::Changed);
            }
            let chunk = &buffer[..count];
            if !checked_prefix {
                checked_prefix = true;
                let sniffed = maka_agent_facts::attachment::sniff_binary_mime(chunk);
                let is_image_header = matches!(
                    sniffed,
                    Some("image/png" | "image/jpeg" | "image/gif" | "image/webp")
                );
                let is_pdf_file = target_path
                    .file_name()
                    .is_some_and(preview::is_pdf_file_name)
                    && sniffed == Some("application/pdf");
                if (image_only && !is_image_header)
                    || is_pdf_file
                    || (chunk.contains(&0) && !is_image_header)
                {
                    return Ok(FileCapture::Binary {
                        bytes: before.len(),
                    });
                }
            }
            bytes.extend_from_slice(chunk);
        }
        interrupted(cancel)?;
        let after = file.metadata()?;
        let same_std_time = |left: io::Result<std::time::SystemTime>,
                             right: io::Result<std::time::SystemTime>| {
            match (left, right) {
                (Ok(a), Ok(b)) => a == b,
                (Err(_), Err(_)) => true,
                _ => false,
            }
        };
        if !after.is_file()
            || after.len() != before.len()
            || bytes.len() as u64 != before.len()
            || !same_std_time(before.modified(), after.modified())
            || !same_std_time(before.created(), after.created())
        {
            return Ok(FileCapture::Changed);
        }

        let digest = content_digest(&bytes);
        let range_version = capture::external_file_version(&target_path, &before)?;
        let version = preview::captured_version(&range_version, &digest);
        if expected_version.is_some_and(|expected| expected != version) {
            return Ok(FileCapture::Changed);
        }
        let content = if let Ok(mime_type) = crate::image::validate(&bytes) {
            FileContent::Image {
                mime_type: mime_type.into(),
            }
        } else if !bytes.contains(&0) && std::str::from_utf8(&bytes).is_ok() {
            FileContent::Text
        } else {
            return Ok(FileCapture::Binary {
                bytes: bytes.len() as u64,
            });
        };
        interrupted(cancel)?;
        Ok(FileCapture::Ready(FileSnapshot {
            version,
            digest,
            content,
            data: bytes,
        }))
    }

    /// Resolve an existing Host-local path outside the workspace for native reveal/open.
    pub fn reveal_external_target(path: &Path) -> io::Result<PathBuf> {
        if !path.is_absolute() {
            return Err(error("files_invalid_path"));
        }
        let meta = std::fs::symlink_metadata(path)?;
        if meta.file_type().is_symlink() {
            if let Ok(canonical) = dunce::canonicalize(path) {
                return Ok(canonical);
            }
            if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
                return Ok(dunce::canonicalize(parent)?.join(name));
            }
            return Ok(path.to_path_buf());
        }
        if !(meta.is_file() || meta.is_dir()) {
            return Err(error("files_invalid_path"));
        }
        dunce::canonicalize(path)
    }

    /// Canonical path of the bound workspace root.
    pub fn root_path(&self) -> &Path {
        &self.anchors[0].path
    }

    /// The workspace path that a home-relative path (`~` or `~/…`) names, or `None`
    /// for the workspace root. A path outside this workspace stays invalid.
    pub fn home_path(
        &self,
        path: &WorkspacePath,
        home: &Path,
    ) -> io::Result<Option<WorkspacePath>> {
        expose((|| {
            let bytes = path.bytes().map_err(|_| error("files_invalid_path"))?;
            let rest = if bytes == b"~" {
                &[][..]
            } else {
                bytes
                    .strip_prefix(b"~/")
                    .ok_or_else(|| error("files_invalid_path"))?
            };
            let rest =
                gix::path::from_bstr(rest.as_bstr()).map_err(|_| error("files_invalid_path"))?;
            let full = dunce::canonicalize(home)?.join(rest);
            let relative = crate::scoped::relative_to_captured(
                &full,
                &self.anchors[0].path,
                &self.anchors[0].directory,
            )
            .ok_or_else(|| error("files_invalid_path"))?;
            if relative.as_os_str().is_empty() {
                return Ok(None);
            }
            WorkspacePath::from_path(relative).map(Some)
        })())
    }

    /// All paths and the Binding are trusted Owner authority; path alone is caller data.
    pub fn open(
        workspace: &Path,
        identity: &Observation,
        private_root: &Path,
        control: &Path,
        binding: Option<&Binding>,
        path: Option<&WorkspacePath>,
        cancel: &AtomicBool,
    ) -> io::Result<Self> {
        expose((|| {
            interrupted(cancel)?;
            let relative = match path {
                Some(path) => {
                    gix::path::from_bstring(path.bytes().map_err(|_| error("files_invalid_path"))?)
                        .map_err(|_| error("files_invalid_path"))?
                }
                None => PathBuf::new(),
            };
            let directory = crate::directory::open(workspace, identity)?;
            let root = dunce::canonicalize(workspace)?;
            let private_root = dunce::canonicalize(private_root)?;
            let control = dunce::canonicalize(control)?;
            let managed = binding.is_some_and(|b| b.directory() == root);
            if binding.is_some() && !managed {
                return Err(error("files_private"));
            }
            let mut result = Self {
                anchors: vec![Anchor {
                    path: root,
                    directory,
                    identity: identity.clone(),
                }],
                relative: relative.clone(),
                private_root,
                control,
                managed,
            };
            if result.excluded(&result.anchors[0].path) {
                return Err(error("files_private"));
            }
            result.descend(&relative, cancel)?;
            result.validate_inner()?;
            Ok(result)
        })())
    }
    fn descend(&mut self, relative: &Path, cancel: &AtomicBool) -> io::Result<()> {
        for component in relative.components() {
            interrupted(cancel)?;
            let parent = self.anchors.last().expect("workspace anchor");
            let path = parent.path.join(component.as_os_str());
            if self.excluded_child(&parent.path, component.as_os_str()) {
                return Err(error("files_private"));
            }
            let directory = parent.directory.open_dir_nofollow(component.as_os_str())?;
            let identity = crate::directory::identity(&directory)?;
            let canonical = canonicalize_anchor(&path).map_err(|_| error("files_changed"))?;
            if !crate::scoped::same_path_spelling(&canonical, &path) || self.excluded(&canonical) {
                return Err(error("files_changed"));
            }
            self.anchors.push(Anchor {
                path: canonical,
                directory,
                identity,
            });
        }
        Ok(())
    }
    pub fn directory_identity(&self) -> &Observation {
        &self.anchors.last().expect("target anchor").identity
    }
    pub fn validate(&self) -> io::Result<()> {
        expose(self.validate_inner())
    }
    fn validate_inner(&self) -> io::Result<()> {
        if dunce::canonicalize(&self.private_root).map_err(|_| error("files_changed"))?
            != self.private_root
            || dunce::canonicalize(&self.control).map_err(|_| error("files_changed"))?
                != self.control
        {
            return Err(error("files_changed"));
        }
        for anchor in &self.anchors {
            let meta = fs::symlink_metadata(&anchor.path).map_err(|_| error("files_changed"))?;
            if !meta.is_dir()
                || meta.file_type().is_symlink()
                || dunce::canonicalize(&anchor.path).map_err(|_| error("files_changed"))?
                    != anchor.path
                || crate::directory::open(&anchor.path, &anchor.identity).is_err()
                || !anchor.identity.matches(&anchor.directory)?
                || self.excluded(&anchor.path)
            {
                return Err(error("files_changed"));
            }
        }
        Ok(())
    }
    fn excluded(&self, path: &Path) -> bool {
        crate::scoped::within_canonical_root(path, &self.control)
            || (crate::scoped::within_canonical_root(path, &self.private_root)
                && !(self.managed
                    && crate::scoped::within_canonical_root(path, &self.anchors[0].path)))
    }
    fn excluded_child(&self, directory: &Path, name: &std::ffi::OsStr) -> bool {
        name.as_encoded_bytes().eq_ignore_ascii_case(b".git")
            || self.excluded(&directory.join(name))
    }
    /// Reconcile only direct, admitted entries through the held target descriptor.
    #[cfg(target_os = "macos")]
    pub fn snapshot(&self, cancel: &AtomicBool) -> io::Result<Snapshot> {
        use cap_std::fs::MetadataExt;
        expose((|| {
            interrupted(cancel)?;
            self.validate_inner()?;
            interrupted(cancel)?;
            let target = self.anchors.last().expect("target anchor");
            let mut entries = BTreeMap::new();
            for entry in target.directory.entries()? {
                interrupted(cancel)?;
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                };
                let name = entry.file_name();
                if self.excluded_child(&target.path, &name) {
                    continue;
                }
                let metadata = match target.directory.symlink_metadata(&name) {
                    Ok(metadata) => metadata,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                };
                interrupted(cancel)?;
                entries.insert(
                    name.as_encoded_bytes().to_vec(),
                    EntryMetadata {
                        dev: metadata.dev(),
                        ino: metadata.ino(),
                        mode: metadata.mode(),
                        nlink: metadata.nlink(),
                        size: metadata.size(),
                        mtime: metadata.mtime(),
                        mtime_nsec: metadata.mtime_nsec(),
                        ctime: metadata.ctime(),
                        ctime_nsec: metadata.ctime_nsec(),
                    },
                );
            }
            interrupted(cancel)?;
            self.validate_inner()?;
            interrupted(cancel)?;
            Ok(Snapshot(entries))
        })())
    }
    pub fn list(&self, after: Option<&FileCursor>, cancel: &AtomicBool) -> io::Result<FilePage> {
        expose(self.list_inner(after, cancel))
    }
    fn list_inner(&self, after: Option<&FileCursor>, cancel: &AtomicBool) -> io::Result<FilePage> {
        interrupted(cancel)?;
        self.validate_inner()?;
        let after_bytes = after
            .map(|cursor| {
                if &cursor.directory_identity != self.directory_identity() {
                    return Err(error("files_invalid_cursor"));
                }
                let bytes = cursor
                    .after
                    .bytes()
                    .map_err(|_| error("files_invalid_cursor"))?;
                let path = gix::path::from_bstr(bytes.as_bstr())
                    .map_err(|_| error("files_invalid_cursor"))?;
                if path.parent().unwrap_or(Path::new("")) != self.relative {
                    return Err(error("files_invalid_cursor"));
                }
                Ok(bytes)
            })
            .transpose()?;
        let target = self.anchors.last().expect("target anchor");
        let mut entries = BTreeMap::new();
        for entry in target.directory.entries()? {
            interrupted(cancel)?;
            let entry = entry?;
            let name = entry.file_name();
            if self.excluded_child(&target.path, &name) {
                continue;
            }
            let relative = gix::path::to_unix_separators_on_windows(
                gix::path::into_bstr(self.relative.join(&name))
                    .map_err(|_| error("files_unavailable"))?,
            )
            .into_owned();
            let path =
                WorkspacePath::from_bytes(&relative).map_err(|_| error("files_invalid_path"))?;
            if after_bytes
                .as_ref()
                .is_some_and(|after| relative.as_slice() <= after.as_slice())
            {
                continue;
            }
            let kind = entry.file_type()?;
            let kind = if kind.is_symlink() {
                FileKind::Symlink
            } else if kind.is_dir() {
                FileKind::Directory
            } else if kind.is_file() {
                FileKind::File
            } else {
                FileKind::Other
            };
            entries.insert(relative.to_vec(), FileEntry { path, kind });
            if entries.len() > PAGE_SIZE + 1 {
                entries.pop_last();
            }
        }
        let has_more = entries.len() > PAGE_SIZE;
        if has_more {
            entries.pop_last();
        }
        let mut page = FilePage {
            directory_identity: self.directory_identity().clone(),
            entries: entries.into_values().collect(),
            next: None,
        };
        let mut more = has_more;
        loop {
            page.next = if more {
                page.entries.last().map(|entry| FileCursor {
                    directory_identity: self.directory_identity().clone(),
                    after: entry.path.clone(),
                })
            } else {
                None
            };
            if page.entries.len() <= 1
                || serde_json::to_vec(&page).map_err(io::Error::other)?.len() <= MAX_PAGE_BYTES
            {
                break;
            }
            page.entries.pop();
            more = true;
        }
        interrupted(cancel)?;
        self.validate_inner()?;
        Ok(page)
    }
    /// Install the nonrecursive anchor chain before emitting Ready or reading a list.
    pub fn watch(&self) -> io::Result<Watch> {
        expose(watch::open(self))
    }
}

#[derive(Debug)]
struct Failure(&'static str);
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for Failure {}
fn error(code: &'static str) -> io::Error {
    io::Error::other(Failure(code))
}
fn expose<T>(value: io::Result<T>) -> io::Result<T> {
    value.map_err(|e| {
        if e.get_ref().is_some_and(|v| v.is::<Failure>()) {
            e
        } else {
            error("files_unavailable")
        }
    })
}
fn interrupted(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(error("files_cancelled"))
    } else {
        Ok(())
    }
}

pub(super) fn policy_access(
    policy: &maka_sandbox::filesystem::Compiled,
    resolved: &Path,
) -> maka_sandbox::filesystem::Access {
    maka_sandbox::policy_path_from_resolved(resolved)
        .map(|path| policy.access(&path))
        .unwrap_or(maka_sandbox::filesystem::Access::Deny)
}

pub(super) fn canonicalize_anchor(path: &Path) -> io::Result<PathBuf> {
    #[cfg(windows)]
    {
        dunce::canonicalize(path).or_else(|err| {
            if let Some(verbatim) = to_verbatim_path(path) {
                dunce::canonicalize(&verbatim)
            } else {
                Err(err)
            }
        })
    }
    #[cfg(not(windows))]
    {
        dunce::canonicalize(path)
    }
}

#[cfg(windows)]
fn to_verbatim_path(path: &Path) -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::path::{Component, Prefix};
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return None;
    };
    match prefix.kind() {
        Prefix::Disk(_) => {
            let mut out = OsString::from(r"\\?\");
            out.push(path.as_os_str());
            Some(out.into())
        }
        Prefix::UNC(..) => {
            let bytes = path.as_os_str().as_encoded_bytes();
            let rest = bytes.strip_prefix(br"\\")?;
            let mut out = OsString::from(r"\\?\UNC\");
            // SAFETY: `bytes` is valid WTF-8 from `OsStr::as_encoded_bytes`,
            // and stripping the ASCII prefix `\\` preserves UTF-8/WTF-8 boundaries.
            out.push(unsafe { std::ffi::OsStr::from_encoded_bytes_unchecked(rest) });
            Some(out.into())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_path_resolves_workspace_subpath_and_rejects_outside_paths() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("Home");
        let workspace = home.join("Desktop").join("Project");
        let private_root = temp.path().join("private");
        let control = temp.path().join("control");
        std::fs::create_dir_all(workspace.join("src")).unwrap();
        std::fs::create_dir_all(&private_root).unwrap();
        std::fs::create_dir_all(&control).unwrap();

        let (canonical, observation) = crate::directory::capture(&workspace).unwrap();
        let cancel = AtomicBool::new(false);
        let dir = Directory::open(
            &canonical,
            &observation,
            &private_root,
            &control,
            None,
            None,
            &cancel,
        )
        .unwrap();

        let exact = WorkspacePath::from_bytes(b"~/Desktop/Project/src").unwrap();
        assert_eq!(
            dir.home_path(&exact, &home)
                .unwrap()
                .map(|p| String::from_utf8(p.bytes().unwrap()).unwrap()),
            Some("src".to_owned())
        );

        let root_ref = WorkspacePath::from_bytes(b"~/Desktop/Project").unwrap();
        assert_eq!(dir.home_path(&root_ref, &home).unwrap(), None);

        let outside = WorkspacePath::from_bytes(b"~/Desktop").unwrap();
        assert!(dir.home_path(&outside, &home).is_err());

        #[cfg(windows)]
        {
            let mixed_case = WorkspacePath::from_bytes(b"~/desktop/project/src").unwrap();
            assert_eq!(
                dir.home_path(&mixed_case, &home)
                    .unwrap()
                    .map(|p| String::from_utf8(p.bytes().unwrap()).unwrap()),
                Some("src".to_owned())
            );
        }
    }
}
