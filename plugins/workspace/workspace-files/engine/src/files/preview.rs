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

//! One complete current-file capture, not a durable artifact or an atomic filesystem snapshot.
use super::*;
use cap_fs_ext::MetadataExt;
use cap_std::fs::Metadata;
use maka_agent_facts::artifact::content_digest;
use sha2::{Digest, Sha256};
use std::io::Read;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentFileContent")]
pub enum FileContent {
    Text,
    Image { mime_type: String },
}

/// Bytes stay within this resource's original native worker until delivery ends.
#[derive(Debug)]
pub struct FileSnapshot {
    pub version: String,
    pub digest: String,
    pub content: FileContent,
    pub data: Vec<u8>,
}

#[derive(Debug)]
pub enum FileCapture {
    Ready(FileSnapshot),
    Absent,
    Changed,
    Binary { bytes: u64 },
    Unsupported { file_kind: FileKind },
}

pub(super) fn captured_version(range_version: &str, digest: &str) -> String {
    content_digest(format!("{range_version}{digest}").as_bytes())
}

impl Directory {
    /// Read relative to a captured workspace directory, preserving opaque path bytes.
    pub fn read_file(
        &self,
        path: &WorkspacePath,
        expected_version: Option<&str>,
        cancel: &AtomicBool,
    ) -> io::Result<FileCapture> {
        expose(self.capture_file(path, expected_version, false, cancel))
    }

    pub fn read_permitted_file(
        &self,
        path: &WorkspacePath,
        version: Option<&str>,
        policy: Option<&maka_sandbox::filesystem::Compiled>,
        image_only: bool,
        cancel: &AtomicBool,
    ) -> io::Result<FileCapture> {
        self.check_read_policy(path, policy)?;
        expose(self.capture_file(path, version, image_only, cancel))
    }

    pub(super) fn check_read_policy(
        &self,
        path: &WorkspacePath,
        policy: Option<&maka_sandbox::filesystem::Compiled>,
    ) -> io::Result<()> {
        if let Some(policy) = policy {
            let relative =
                gix::path::from_bstring(path.bytes().map_err(|_| error("files_invalid_path"))?)
                    .map_err(|_| error("files_invalid_path"))?;
            let joined = crate::scoped::join_preserving_components(self.root_path(), &relative);
            if !policy_access(policy, &joined).can_read() {
                return Err(error("files_private"));
            }
        }
        Ok(())
    }

    fn capture_file(
        &self,
        path: &WorkspacePath,
        expected_version: Option<&str>,
        image_only: bool,
        cancel: &AtomicBool,
    ) -> io::Result<FileCapture> {
        let (directory, name) = match self.file_parent(path, cancel) {
            Ok(parent) => parent,
            Err(reason) if reason.kind() == io::ErrorKind::NotFound => {
                return Ok(FileCapture::Absent);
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
                return Ok(FileCapture::Absent);
            }
            Err(reason) => return Err(reason),
        };
        let kind = if visible.file_type().is_symlink() {
            FileKind::Symlink
        } else if visible.is_dir() {
            FileKind::Directory
        } else if visible.is_file() {
            FileKind::File
        } else {
            FileKind::Other
        };
        if kind != FileKind::File {
            return Ok(FileCapture::Unsupported { file_kind: kind });
        }
        let mut file = target
            .directory
            .open_with(name, crate::workspace::options().read(true))?;
        let before = file.metadata()?;
        if !same_file(&before, &visible) {
            return Ok(FileCapture::Changed);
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
                let is_pdf_file = is_pdf_file_name(name) && sniffed == Some("application/pdf");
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
        let visible = match target.directory.symlink_metadata(name) {
            Ok(value) => value,
            Err(reason) if reason.kind() == io::ErrorKind::NotFound => {
                return Ok(FileCapture::Changed);
            }
            Err(reason) => return Err(reason),
        };
        directory.validate_inner()?;
        self.validate_inner()?;
        if !same_version(&before, &after)?
            || !same_version(&before, &visible)?
            || bytes.len() as u64 != before.len()
        {
            return Ok(FileCapture::Changed);
        }
        let digest = content_digest(&bytes);
        let version = self.file_version(&directory, path, &before, &digest)?;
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

    /// Select an existing, non-link workspace entry without reading its contents.
    pub fn reveal_target(
        &self,
        path: &WorkspacePath,
        policy: Option<&maka_sandbox::filesystem::Compiled>,
        cancel: &AtomicBool,
    ) -> io::Result<PathBuf> {
        self.check_read_policy(path, policy)?;
        let (parent, name) = self.file_parent(path, cancel)?;
        let target = parent.anchors.last().expect("file parent");
        let absolute = target.path.join(&name);
        let meta = target.directory.symlink_metadata(&name)?;
        if meta.file_type().is_symlink() || !(meta.is_file() || meta.is_dir()) {
            return Err(error("files_private"));
        }
        let canonical = canonicalize_anchor(&absolute)?;
        // On case-insensitive filesystems the leaf spelling may change, and on Windows
        // crossing MAX_PATH can introduce a `\\?\` prefix on `canonical` while `target.path`
        // remains non-verbatim. Check the resolved entry against the same access boundaries.
        if !canonical
            .parent()
            .is_some_and(|parent_path| crate::scoped::same_path_spelling(parent_path, &target.path))
            || canonical
                .file_name()
                .is_none_or(|name| parent.excluded_child(&target.path, name))
            || policy.is_some_and(|p| !policy_access(p, &canonical).can_read())
        {
            return Err(error("files_private"));
        }
        parent.validate_inner()?;
        Ok(canonical)
    }

    pub(super) fn file_parent(
        &self,
        path: &WorkspacePath,
        cancel: &AtomicBool,
    ) -> io::Result<(Self, std::ffi::OsString)> {
        interrupted(cancel)?;
        self.validate_inner()?;
        let relative =
            gix::path::from_bstring(path.bytes().map_err(|_| error("files_invalid_path"))?)
                .map_err(|_| error("files_invalid_path"))?;
        let parent = relative
            .parent()
            .ok_or_else(|| error("files_invalid_path"))?;
        let name = relative
            .file_name()
            .ok_or_else(|| error("files_invalid_path"))?;
        let anchor = self.anchors.last().expect("target anchor");
        let mut directory = Self {
            anchors: vec![Anchor {
                path: anchor.path.clone(),
                directory: anchor.directory.try_clone()?,
                identity: anchor.identity.clone(),
            }],
            relative: self.relative.join(parent),
            private_root: self.private_root.clone(),
            control: self.control.clone(),
            managed: self.managed,
        };
        directory.descend(parent, cancel)?;
        directory.validate_inner()?;
        let target = directory.anchors.last().expect("file parent");
        if directory.excluded_child(&target.path, name) {
            return Err(error("files_private"));
        }
        Ok((directory, name.to_owned()))
    }

    fn file_version(
        &self,
        directory: &Self,
        path: &WorkspacePath,
        metadata: &Metadata,
        digest: &str,
    ) -> io::Result<String> {
        let range_version = self.workspace_file_version(directory, path, metadata)?;
        Ok(captured_version(&range_version, digest))
    }

    /// Replace an existing, single-link text file only while its captured version still matches.
    pub fn save_text(
        &self,
        path: &WorkspacePath,
        expected: &str,
        text: &str,
        policy: Option<&maka_sandbox::filesystem::Compiled>,
        cancel: &AtomicBool,
    ) -> io::Result<Option<String>> {
        use std::io::Write;
        if text.contains('\0') {
            return Err(error("files_invalid_text"));
        }
        let (parent, name) = match self.file_parent(path, cancel) {
            Ok(parent) => parent,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        };
        let target = parent.anchors.last().expect("file parent");
        if policy.is_some_and(|p| {
            let child = crate::scoped::join_preserving_components(&target.path, Path::new(&name));
            !policy_access(p, &child).can_write() || !policy_access(p, &target.path).can_write()
        }) {
            return Err(error("files_read_only"));
        }
        let dir = &target.directory;
        let mut opts = crate::workspace::options();
        let meta = match dir.symlink_metadata(&name) {
            Ok(meta) if meta.is_file() => meta,
            Ok(_) => return Ok(None),
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        };
        if meta.nlink() != 1 {
            return Err(error("files_hard_link"));
        }
        let original = dir.open_with(&name, opts.read(true).write(true))?;
        if !same_version(&meta, &original.metadata()?)? {
            return Ok(None);
        }
        let mut digest = Sha256::new();
        let mut reader = (&original).take(meta.len());
        let mut buffer = [0; 8192];
        while reader.limit() != 0 {
            interrupted(cancel)?;
            let count = reader.read(&mut buffer)?;
            if count == 0 {
                return Ok(None);
            }
            digest.update(&buffer[..count]);
        }
        let digest = crate::publication::finish_digest(digest);
        if self.file_version(&parent, path, &meta, &digest)? != expected {
            return Ok(None);
        }
        let temporary = format!(".maka-edit-{}", uuid::Uuid::new_v4());
        let mut staged = dir.open_with(
            &temporary,
            crate::workspace::options().write(true).create_new(true),
        )?;
        let apply = (|| {
            staged.write_all(text.as_bytes())?;
            staged.set_permissions(meta.permissions())?;
            let staged_meta = staged.metadata()?;
            let version = self.file_version(
                &parent,
                path,
                &staged_meta,
                &content_digest(text.as_bytes()),
            )?;
            let coordinator = crate::WriteCoordinator::shared();
            let _guard = coordinator
                .mutation
                .lock()
                .map_err(|_| io::Error::other("file writer lock poisoned"))?;
            interrupted(cancel)?;
            self.validate_inner()?;
            parent.validate_inner()?;
            let current = match dir.symlink_metadata(&name) {
                Ok(current) => current,
                Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(err) => return Err(err),
            };
            if !same_version(&meta, &current)? || current.permissions() != meta.permissions() {
                return Ok(None);
            }
            if current.nlink() != 1 {
                return Err(error("files_hard_link"));
            }
            if !same_version(&staged_meta, &dir.symlink_metadata(&temporary)?)? {
                return Ok(None);
            }
            dir.rename(&temporary, dir, &name)?;
            Ok(Some(version))
        })();
        if !matches!(apply, Ok(Some(_))) {
            dir.remove_file(&temporary)?;
        }
        apply
    }
}

pub(super) fn same_file(left: &Metadata, right: &Metadata) -> bool {
    left.is_file() && right.is_file() && left.dev() == right.dev() && left.ino() == right.ino()
}

pub(super) fn same_version(left: &Metadata, right: &Metadata) -> io::Result<bool> {
    Ok(same_file(left, right)
        && left.len() == right.len()
        && left.modified()? == right.modified()?
        && left.created().ok() == right.created().ok())
}

pub(super) fn is_pdf_file_name(name: &std::ffi::OsStr) -> bool {
    Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
}

pub(super) fn time(time: Option<cap_std::time::SystemTime>) -> Option<(u64, u32)> {
    time.and_then(|value| value.into_std().duration_since(std::time::UNIX_EPOCH).ok())
        .map(|value| (value.as_secs(), value.subsec_nanos()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use tempfile::tempdir;

    #[test]
    fn ascii_pdf_fast_bails_as_binary_without_misclassifying_as_text() {
        let temp = tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let workspace = root.join("ws");
        let private = root.join("private");
        let control = root.join("control");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&private).unwrap();
        std::fs::create_dir_all(&control).unwrap();
        let (workspace, identity) = crate::directory::capture(&workspace).unwrap();
        let cancel = AtomicBool::new(false);
        let dir = Directory::open(
            &workspace, &identity, &private, &control, None, None, &cancel,
        )
        .unwrap();

        let pdf_bytes = b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog >>\nendobj\n%%EOF\n";
        std::fs::write(workspace.join("report.pdf"), pdf_bytes).unwrap();
        std::fs::write(workspace.join("notes.txt"), pdf_bytes).unwrap();

        let pdf = dir
            .read_file(
                &WorkspacePath::from_path(Path::new("report.pdf")).unwrap(),
                None,
                &cancel,
            )
            .unwrap();
        assert!(matches!(
            pdf,
            FileCapture::Binary { bytes } if bytes == pdf_bytes.len() as u64
        ));

        let external =
            Directory::read_external_file(&workspace.join("report.pdf"), None, false, &cancel)
                .unwrap();
        assert!(matches!(
            external,
            FileCapture::Binary { bytes } if bytes == pdf_bytes.len() as u64
        ));

        let text = dir
            .read_file(
                &WorkspacePath::from_path(Path::new("notes.txt")).unwrap(),
                None,
                &cancel,
            )
            .unwrap();
        assert!(matches!(
            text,
            FileCapture::Ready(FileSnapshot {
                content: FileContent::Text,
                ..
            })
        ));
    }

    #[cfg(windows)]
    #[test]
    fn windows_noncanonical_casing_long_paths_and_excluded_dirs_respect_policy() {
        use crate::path::FileReadPath;
        use maka_sandbox::filesystem::{Access, Policy, Rule};

        let temp = tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let workspace = root.join("ws");
        let private = root.join("private");
        let control = workspace.join(".maka-control");
        std::fs::create_dir_all(workspace.join("src")).unwrap();
        std::fs::create_dir_all(&private).unwrap();
        std::fs::create_dir_all(&control).unwrap();
        std::fs::write(workspace.join("src\\main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(control.join("secret.txt"), "hidden\n").unwrap();

        let (workspace, identity) = crate::directory::capture(&workspace).unwrap();
        let cancel = AtomicBool::new(false);
        let dir = Directory::open(
            &workspace, &identity, &private, &control, None, None, &cancel,
        )
        .unwrap();

        let policy_root = maka_sandbox::policy_path_from_resolved(&workspace)
            .unwrap()
            .into_owned();
        let policy = Policy {
            default: Access::Deny,
            rules: vec![Rule::subtree(&policy_root, Access::Write)],
            deny_globs: vec![],
        }
        .compile()
        .unwrap();

        // 1. Differently-cased excluded control directory must never resolve as Workspace.
        let excluded_link = dir
            .resolve_link(b".MAKA-CONTROL/secret.txt".to_vec(), None)
            .unwrap();
        assert!(
            matches!(excluded_link, FileReadPath::External { .. }),
            "differently-cased control path should be excluded, got {excluded_link:?}"
        );

        // 2. Non-canonical casing link (SRC/main.rs for src/main.rs) reads, reveals, and saves.
        let link = dir.resolve_link(b"SRC/main.rs".to_vec(), None).unwrap();
        let ws_path = match link {
            FileReadPath::Workspace(p) => p,
            other => panic!("expected Workspace path, got {other:?}"),
        };
        let captured = dir
            .read_permitted_file(&ws_path, None, Some(&policy), false, &cancel)
            .unwrap();
        let version = match captured {
            FileCapture::Ready(snap) => {
                assert_eq!(snap.data, b"fn main() {}\n");
                snap.version
            }
            other => panic!("expected Ready snapshot, got {other:?}"),
        };
        let revealed = dir.reveal_target(&ws_path, Some(&policy), &cancel).unwrap();
        assert!(crate::scoped::same_path_spelling(
            &revealed,
            &workspace.join("src\\main.rs")
        ));
        let saved = dir
            .save_text(
                &ws_path,
                &version,
                "fn main() { /* ok */ }\n",
                Some(&policy),
                &cancel,
            )
            .unwrap();
        assert!(saved.is_some());

        // 3. Long path > 260 UTF-16 code units (dunce::canonicalize keeps `\\?\`) reads, reveals,
        //    and saves under compiled policy, including when parent <= 256 and file > 260.
        let wide_len = |p: &Path| {
            use std::os::windows::ffi::OsStrExt;
            p.as_os_str().encode_wide().count()
        };
        let mut long_rel = PathBuf::new();
        while wide_len(&policy_root.join(&long_rel)) < 220 {
            long_rel.push("segment_0123456789_abcdef");
        }
        let boundary_dir = policy_root.join(&long_rel);
        assert!(wide_len(&boundary_dir) <= 256);
        let boundary_file_name = "long_boundary_crossing_file_name_0123456789_0123456789.txt";
        let boundary_file = boundary_dir.join(boundary_file_name);
        assert!(wide_len(&boundary_file) > 260);
        std::fs::create_dir_all(&boundary_dir).unwrap();
        let verbatim_boundary_file = PathBuf::from(format!(r"\\?\{}", boundary_file.display()));
        std::fs::write(&verbatim_boundary_file, "boundary\n").unwrap();

        let boundary_ws = WorkspacePath::from_path(&long_rel.join(boundary_file_name)).unwrap();
        let boundary_read = dir
            .read_permitted_file(&boundary_ws, None, Some(&policy), false, &cancel)
            .unwrap();
        let boundary_version = match boundary_read {
            FileCapture::Ready(snap) => {
                assert_eq!(snap.data, b"boundary\n");
                snap.version
            }
            other => panic!("expected Ready for boundary long file, got {other:?}"),
        };
        let boundary_revealed = dir
            .reveal_target(&boundary_ws, Some(&policy), &cancel)
            .unwrap();
        assert!(crate::scoped::same_path_spelling(
            &boundary_revealed,
            &boundary_file
        ));
        assert!(
            dir.save_text(
                &boundary_ws,
                &boundary_version,
                "boundary updated\n",
                Some(&policy),
                &cancel,
            )
            .unwrap()
            .is_some()
        );

        // Also test a directory anchor itself > 260 UTF-16 code units.
        let deeper_rel = long_rel.join("deep_dir_0123456789_0123456789_0123456789");
        let deeper_dir = policy_root.join(&deeper_rel);
        assert!(wide_len(&deeper_dir) > 260);
        let verbatim_deeper_dir = PathBuf::from(format!(r"\\?\{}", deeper_dir.display()));
        std::fs::create_dir_all(&verbatim_deeper_dir).unwrap();
        std::fs::write(verbatim_deeper_dir.join("note.txt"), "deep\n").unwrap();
        let deeper_ws = WorkspacePath::from_path(&deeper_rel.join("note.txt")).unwrap();
        let deeper_read = dir
            .read_permitted_file(&deeper_ws, None, Some(&policy), false, &cancel)
            .unwrap();
        let deeper_version = match deeper_read {
            FileCapture::Ready(snap) => {
                assert_eq!(snap.data, b"deep\n");
                snap.version
            }
            other => panic!("expected Ready for deep long file, got {other:?}"),
        };
        assert!(
            dir.reveal_target(&deeper_ws, Some(&policy), &cancel)
                .is_ok()
        );
        assert!(
            dir.save_text(
                &deeper_ws,
                &deeper_version,
                "deep updated\n",
                Some(&policy),
                &cancel,
            )
            .unwrap()
            .is_some()
        );
    }
}
