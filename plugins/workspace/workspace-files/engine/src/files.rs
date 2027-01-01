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
use crate::{
    directory::Observation,
    path::{FileReadPath, WorkspacePath},
    worktree::Binding,
};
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
#[schemars(rename = "AgentDirectoryListCursor")]
pub enum DirectoryListCursor {
    Workspace {
        #[schemars(with = "String")]
        directory_identity: Observation,
        is_directory: bool,
        after: WorkspacePath,
    },
    External {
        #[schemars(with = "String")]
        directory_identity: Observation,
        is_directory: bool,
        after: String,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentDirectoryListEntry")]
pub struct DirectoryListEntry {
    pub name: String,
    pub path: FileReadPath,
    pub kind: FileKind,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentDirectoryListPage")]
pub struct DirectoryListPage {
    #[schemars(with = "String")]
    pub directory_identity: Observation,
    pub entries: Vec<DirectoryListEntry>,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<DirectoryListCursor>")]
    pub next: Option<DirectoryListCursor>,
    #[serde(default)]
    pub has_omitted_entries: bool,
    #[serde(default)]
    pub workspace_root: bool,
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
    pub fn list_permitted(
        &self,
        after: Option<&DirectoryListCursor>,
        policy: Option<&maka_sandbox::filesystem::Compiled>,
        cancel: &AtomicBool,
    ) -> io::Result<DirectoryListPage> {
        expose(self.list_permitted_inner(after, policy, cancel))
    }

    fn list_permitted_inner(
        &self,
        after: Option<&DirectoryListCursor>,
        policy: Option<&maka_sandbox::filesystem::Compiled>,
        cancel: &AtomicBool,
    ) -> io::Result<DirectoryListPage> {
        interrupted(cancel)?;
        self.validate_inner()?;
        let target = self.anchors.last().expect("target anchor");
        if let Some(policy) = policy {
            if !policy_access(policy, &target.path).can_read() {
                return Err(error("files_private"));
            }
        }
        let after_key = match after {
            None => None,
            Some(DirectoryListCursor::Workspace {
                directory_identity,
                is_directory,
                after,
            }) => {
                if directory_identity != self.directory_identity() {
                    return Err(error("files_invalid_cursor"));
                }
                let bytes = after.bytes().map_err(|_| error("files_invalid_cursor"))?;
                let rel_path = gix::path::from_bstr(bytes.as_bstr())
                    .map_err(|_| error("files_invalid_cursor"))?;
                if rel_path.parent().unwrap_or(Path::new("")) != self.relative {
                    return Err(error("files_invalid_cursor"));
                }
                let name_bytes = bytes.rsplit(|&b| b == b'/').next().unwrap_or(&bytes);
                let name = String::from_utf8_lossy(name_bytes).into_owned();
                Some(workspace_sort_key(*is_directory, &name, bytes))
            }
            Some(DirectoryListCursor::External { .. }) => {
                return Err(error("files_invalid_cursor"));
            }
        };

        let mut candidates = BTreeMap::new();
        let mut has_omitted_entries = false;
        for entry in target.directory.entries()? {
            interrupted(cancel)?;
            let Ok(entry) = entry else {
                has_omitted_entries = true;
                continue;
            };
            let os_name = entry.file_name();
            if self.excluded_child(&target.path, &os_name) {
                continue;
            }
            if let Some(policy) = policy {
                if !policy_access(policy, &target.path.join(&os_name)).can_read() {
                    continue;
                }
            }
            let Ok(relative) = gix::path::into_bstr(self.relative.join(&os_name))
                .map(|b| gix::path::to_unix_separators_on_windows(b).into_owned())
            else {
                has_omitted_entries = true;
                continue;
            };
            let Ok(ws_path) = WorkspacePath::from_bytes(&relative) else {
                has_omitted_entries = true;
                continue;
            };
            let Some(kind) =
                resolve_entry_kind(entry.file_type().ok().map(file_kind_from_cap_type), || {
                    target
                        .directory
                        .symlink_metadata(&os_name)
                        .map(|m| file_kind_from_cap_type(m.file_type()))
                })
            else {
                has_omitted_entries = true;
                continue;
            };
            let is_dir = kind == FileKind::Directory;
            let name_bytes = relative.rsplit(|&b| b == b'/').next().unwrap_or(&relative);
            let name = String::from_utf8_lossy(name_bytes).into_owned();
            let sort_key = workspace_sort_key(is_dir, &name, relative.to_vec());
            if after_key.as_ref().is_some_and(|cursor| sort_key <= *cursor) {
                continue;
            }
            candidates.insert(sort_key, (name, ws_path, kind));
            if candidates.len() > PAGE_SIZE + 1 {
                candidates.pop_last();
            }
        }
        let has_more = candidates.len() > PAGE_SIZE;
        if has_more {
            candidates.pop_last();
        }
        let entries = candidates
            .into_values()
            .map(|(name, ws_path, kind)| DirectoryListEntry {
                name,
                path: FileReadPath::Workspace(ws_path),
                kind,
            })
            .collect();
        let identity = self.directory_identity().clone();
        let mut page = DirectoryListPage {
            directory_identity: identity.clone(),
            entries,
            next: None,
            has_omitted_entries,
            workspace_root: self.relative.as_os_str().is_empty(),
        };
        let mut more = has_more;
        loop {
            page.next = if more {
                page.entries.last().and_then(|entry| match &entry.path {
                    FileReadPath::Workspace(ws_path) => Some(DirectoryListCursor::Workspace {
                        directory_identity: identity.clone(),
                        is_directory: entry.kind == FileKind::Directory,
                        after: ws_path.clone(),
                    }),
                    FileReadPath::External { .. } => None,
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

    pub fn list_external_directory(
        path: &Path,
        after: Option<&DirectoryListCursor>,
        policy: Option<&maka_sandbox::filesystem::Compiled>,
        excluded: &[PathBuf],
        allowed_root: Option<&Path>,
        control: &Path,
        cancel: &AtomicBool,
    ) -> io::Result<DirectoryListPage> {
        expose((|| {
            interrupted(cancel)?;
            if !path.is_absolute() {
                return Err(error("files_invalid_path"));
            }
            let after_cursor = match after {
                None => None,
                Some(DirectoryListCursor::External {
                    directory_identity,
                    is_directory,
                    after,
                }) => {
                    if after.is_empty() || !is_valid_entry_name(after) {
                        return Err(error("files_invalid_cursor"));
                    }
                    Some((directory_identity, *is_directory, after.as_str()))
                }
                Some(DirectoryListCursor::Workspace { .. }) => {
                    return Err(error("files_invalid_cursor"));
                }
            };
            let link_meta = fs::symlink_metadata(path)?;
            if link_meta.file_type().is_symlink() {
                let target_meta = fs::metadata(path)?;
                if !target_meta.is_dir() {
                    return Err(error("files_not_directory"));
                }
            } else if !link_meta.is_dir() {
                return Err(error("files_not_directory"));
            }

            let (canonical_raw, dir_handle, observed) =
                crate::directory::capture_directory(path).map_err(map_capture_error)?;
            let canonical_dir = normalize_compare_path(&canonical_raw)?;
            if let Some((cursor_identity, _, _)) = after_cursor {
                if cursor_identity != &observed {
                    return Err(error("files_invalid_cursor"));
                }
            }

            let canonical_control = canonicalize_exclusion_prefix(control)?;
            let mut canonical_excluded = Vec::with_capacity(excluded.len());
            for prefix in excluded {
                canonical_excluded.push(canonicalize_exclusion_prefix(prefix)?);
            }
            let canonical_allowed = allowed_root
                .map(canonicalize_exclusion_prefix)
                .transpose()?;
            let is_excluded = |candidate: &Path| -> io::Result<bool> {
                let normalized = normalize_compare_path(candidate)?;
                Ok(
                    crate::scoped::within_canonical_root(&normalized, &canonical_control)
                        || (canonical_excluded.iter().any(|prefix| {
                            crate::scoped::within_canonical_root(&normalized, prefix)
                        }) && !canonical_allowed.as_ref().is_some_and(|ws| {
                            crate::scoped::within_canonical_root(&normalized, ws)
                        })),
                )
            };
            if is_excluded(&canonical_dir)?
                || policy.is_some_and(|p| !policy_access(p, &canonical_dir).can_read())
            {
                return Err(error("files_private"));
            }

            let after_key = after_cursor.map(|(_, is_dir, name)| external_sort_key(is_dir, name));
            let mut candidates = BTreeMap::new();
            let mut has_omitted_entries = false;
            for item in dir_handle.entries()? {
                interrupted(cancel)?;
                let Ok(item) = item else {
                    has_omitted_entries = true;
                    continue;
                };
                let os_name = item.file_name();
                let Ok(name) = os_name.clone().into_string() else {
                    has_omitted_entries = true;
                    continue;
                };
                if name.is_empty() || !is_valid_entry_name(&name) {
                    has_omitted_entries = true;
                    continue;
                }
                let child_path = canonical_dir.join(&name);
                match is_excluded(&child_path) {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(_) => {
                        has_omitted_entries = true;
                        continue;
                    }
                }
                if policy.is_some_and(|p| !policy_access(p, &child_path).can_read()) {
                    continue;
                }
                let Some(absolute) = child_path.to_str().map(str::to_owned) else {
                    has_omitted_entries = true;
                    continue;
                };
                let Some(kind) =
                    resolve_entry_kind(item.file_type().ok().map(file_kind_from_cap_type), || {
                        dir_handle
                            .symlink_metadata(&os_name)
                            .map(|m| file_kind_from_cap_type(m.file_type()))
                    })
                else {
                    has_omitted_entries = true;
                    continue;
                };
                let is_dir = kind == FileKind::Directory;
                let sort_key = external_sort_key(is_dir, &name);
                if after_key.as_ref().is_some_and(|cursor| sort_key <= *cursor) {
                    continue;
                }
                candidates.insert(sort_key, (name, absolute, kind));
                if candidates.len() > PAGE_SIZE + 1 {
                    candidates.pop_last();
                }
            }
            let has_more = candidates.len() > PAGE_SIZE;
            if has_more {
                candidates.pop_last();
            }
            let entries = candidates
                .into_values()
                .map(|(name, absolute, kind)| DirectoryListEntry {
                    name,
                    path: FileReadPath::External { absolute },
                    kind,
                })
                .collect();
            let mut page = DirectoryListPage {
                directory_identity: observed.clone(),
                entries,
                next: None,
                has_omitted_entries,
                workspace_root: false,
            };
            let mut more = has_more;
            loop {
                page.next = if more {
                    page.entries
                        .last()
                        .map(|entry| DirectoryListCursor::External {
                            directory_identity: observed.clone(),
                            is_directory: entry.kind == FileKind::Directory,
                            after: entry.name.clone(),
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
            if !observed.matches(&dir_handle)? {
                return Err(error("files_changed"));
            }
            crate::directory::open(&canonical_raw, &observed).map_err(map_capture_error)?;
            Ok(page)
        })())
    }

    /// Install the nonrecursive anchor chain before emitting Ready or reading a list.
    pub fn watch(&self) -> io::Result<Watch> {
        expose(watch::open(self))
    }
}

fn file_kind_from_cap_type(file_type: cap_std::fs::FileType) -> FileKind {
    if file_type.is_symlink() {
        FileKind::Symlink
    } else if file_type.is_dir() {
        FileKind::Directory
    } else if file_type.is_file() {
        FileKind::File
    } else {
        FileKind::Other
    }
}

fn workspace_sort_key(is_dir: bool, name: &str, relative: Vec<u8>) -> (u8, String, Vec<u8>) {
    (if is_dir { 0 } else { 1 }, name.to_lowercase(), relative)
}

fn resolve_entry_kind(
    known_kind: Option<FileKind>,
    fallback: impl FnOnce() -> io::Result<FileKind>,
) -> Option<FileKind> {
    match known_kind {
        Some(kind) => Some(kind),
        None => fallback().ok(),
    }
}

fn external_sort_key(is_dir: bool, name: &str) -> (u8, String, String) {
    (
        if is_dir { 0 } else { 1 },
        name.to_lowercase(),
        name.to_owned(),
    )
}

fn is_valid_entry_name(name: &str) -> bool {
    #[cfg(windows)]
    {
        !name.contains(['/', '\\', '\0'])
    }
    #[cfg(not(windows))]
    {
        !name.contains(['/', '\0'])
    }
}

fn map_capture_error(err: io::Error) -> io::Error {
    if err.kind() == io::ErrorKind::PermissionDenied
        && err
            .to_string()
            .contains("authorized directory was replaced")
    {
        return error("files_changed");
    }
    err
}

fn normalize_compare_path(path: &Path) -> io::Result<PathBuf> {
    maka_sandbox::policy_path_from_resolved(path)
        .map(|resolved| resolved.into_owned())
        .map_err(|_| error("files_invalid_path"))
}

fn canonicalize_exclusion_prefix(path: &Path) -> io::Result<PathBuf> {
    match canonicalize_anchor(path) {
        Ok(resolved) => normalize_compare_path(&resolved),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            let mut missing = Vec::new();
            let mut current = path;
            while let Some(parent) = current.parent() {
                if let Some(name) = current.file_name() {
                    missing.push(name.to_os_string());
                }
                match canonicalize_anchor(parent) {
                    Ok(mut resolved) => {
                        for part in missing.into_iter().rev() {
                            resolved.push(part);
                        }
                        return normalize_compare_path(&resolved);
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => current = parent,
                    Err(e) => return Err(e),
                }
            }
            normalize_compare_path(path)
        }
        Err(err) => Err(err),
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
        } else if e.kind() == io::ErrorKind::PermissionDenied {
            error("files_permission_denied")
        } else if e.kind() == io::ErrorKind::NotFound {
            error("files_not_found")
        } else if e.kind() == io::ErrorKind::NotADirectory {
            error("files_not_directory")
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

    #[test]
    fn unknown_file_type_fallback_preserves_directory_sort_and_monotonic_cursor() {
        let raw = vec![
            (
                "a_file.txt",
                Some(FileKind::File),
                Err(io::ErrorKind::Other),
            ),
            ("b_unknown_dir", None, Ok(FileKind::Directory)),
            (
                "c_dir",
                Some(FileKind::Directory),
                Err(io::ErrorKind::Other),
            ),
            ("d_broken", None, Err(io::ErrorKind::PermissionDenied)),
            (
                "z_file.txt",
                Some(FileKind::File),
                Err(io::ErrorKind::Other),
            ),
        ];
        let page_from =
            |after: Option<(bool, &str)>| -> (Vec<(&str, FileKind)>, Option<(bool, &str)>, bool) {
                let after_key = after.map(|(is_dir, name)| external_sort_key(is_dir, name));
                let mut candidates = BTreeMap::new();
                let mut omitted = false;
                for &(name, known, ref fb) in &raw {
                    let Some(kind) = resolve_entry_kind(known, || fb.map_err(io::Error::from))
                    else {
                        omitted = true;
                        continue;
                    };
                    let key = external_sort_key(kind == FileKind::Directory, name);
                    if after_key.as_ref().is_some_and(|c| key <= *c) {
                        continue;
                    }
                    candidates.insert(key, (name, kind));
                    if candidates.len() > 3 {
                        candidates.pop_last();
                    }
                }
                let has_more = candidates.len() > 2;
                if has_more {
                    candidates.pop_last();
                }
                let entries: Vec<_> = candidates.into_values().collect();
                let next = if has_more {
                    entries
                        .last()
                        .map(|&(name, kind)| (kind == FileKind::Directory, name))
                } else {
                    None
                };
                (entries, next, omitted)
            };

        let (p1, c1, o1) = page_from(None);
        assert!(o1);
        assert_eq!(
            p1,
            vec![
                ("b_unknown_dir", FileKind::Directory),
                ("c_dir", FileKind::Directory)
            ]
        );
        assert_eq!(c1, Some((true, "c_dir")));
        let (p2, c2, _) = page_from(c1);
        assert_eq!(
            p2,
            vec![
                ("a_file.txt", FileKind::File),
                ("z_file.txt", FileKind::File)
            ]
        );
        assert_eq!(c2, None);
    }
}
