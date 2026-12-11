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

//! Permission-checked workspace and external `.docx` preview capture.

use super::preview::same_version;
use super::range::{
    ExternalTarget, cap_file_kind, external_file_range_version, inspect_external_target,
    same_std_version,
};
use super::*;
use crate::docx::{DocxInvalidReason, DocxParseError, MAX_DOCX_ARCHIVE_BYTES, parse_docx};

/// Extracted Markdown and metadata from an authorized `.docx` file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocxPreviewDocument {
    pub version: String,
    pub bytes: u64,
    pub markdown: String,
    pub title: Option<String>,
    pub author: Option<String>,
    pub paragraph_count: u64,
    pub word_count: u64,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocxPreviewCapture {
    Ready(DocxPreviewDocument),
    Absent,
    Changed,
    Unsupported {
        file_kind: FileKind,
    },
    Encrypted {
        bytes: u64,
    },
    Invalid {
        bytes: u64,
        reason: DocxInvalidReason,
    },
}

impl Directory {
    /// Parse a `.docx` file inside the workspace under the workspace read policy and sandbox boundaries.
    pub fn read_permitted_docx(
        &self,
        path: &WorkspacePath,
        expected_version: Option<&str>,
        policy: Option<&maka_sandbox::filesystem::Compiled>,
        cancel: &AtomicBool,
    ) -> io::Result<DocxPreviewCapture> {
        self.check_read_policy(path, policy)?;
        expose(self.capture_docx(path, expected_version, cancel))
    }

    /// Parse a Host-local `.docx` file outside the workspace for read-only preview.
    pub fn read_external_docx(
        path: &Path,
        expected_version: Option<&str>,
        cancel: &AtomicBool,
    ) -> io::Result<DocxPreviewCapture> {
        expose(capture_external_docx(path, expected_version, cancel))
    }

    fn capture_docx(
        &self,
        path: &WorkspacePath,
        expected_version: Option<&str>,
        cancel: &AtomicBool,
    ) -> io::Result<DocxPreviewCapture> {
        interrupted(cancel)?;
        let (directory, name) = match self.file_parent(path, cancel) {
            Ok(parent) => parent,
            Err(reason) if reason.kind() == io::ErrorKind::NotFound => {
                return Ok(DocxPreviewCapture::Absent);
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
                return Ok(DocxPreviewCapture::Absent);
            }
            Err(reason) => return Err(reason),
        };
        let kind = cap_file_kind(&visible);
        if kind != FileKind::File {
            return Ok(DocxPreviewCapture::Unsupported { file_kind: kind });
        }

        let file = match target
            .directory
            .open_with(name, crate::workspace::options().read(true))
        {
            Ok(file) => file,
            Err(reason) if reason.kind() == io::ErrorKind::NotFound => {
                directory.validate_inner()?;
                return Ok(DocxPreviewCapture::Absent);
            }
            Err(reason) => return Err(reason),
        };

        let before = file.metadata()?;
        let open_kind = cap_file_kind(&before);
        if open_kind != FileKind::File {
            return Ok(DocxPreviewCapture::Unsupported {
                file_kind: open_kind,
            });
        }
        if !same_version(&visible, &before)? {
            return Ok(DocxPreviewCapture::Changed);
        }

        let bytes = before.len();
        let version = self.file_range_version(&directory, path, &before)?;
        if expected_version.is_some_and(|expected| expected != version) {
            return Ok(DocxPreviewCapture::Changed);
        }
        if bytes > MAX_DOCX_ARCHIVE_BYTES {
            return Ok(DocxPreviewCapture::Invalid {
                bytes,
                reason: DocxInvalidReason::XmlTooLarge,
            });
        }

        let parsed = parse_docx(&file, cancel);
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
        if !unchanged {
            return Ok(DocxPreviewCapture::Changed);
        }

        map_parse_result(parsed, version, bytes)
    }
}

fn capture_external_docx(
    path: &Path,
    expected_version: Option<&str>,
    cancel: &AtomicBool,
) -> io::Result<DocxPreviewCapture> {
    interrupted(cancel)?;
    if !path.is_absolute() {
        return Err(error("files_invalid_path"));
    }

    let target_path = match inspect_external_target(path)? {
        ExternalTarget::Absent => return Ok(DocxPreviewCapture::Absent),
        ExternalTarget::Unsupported { file_kind } => {
            return Ok(DocxPreviewCapture::Unsupported { file_kind });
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
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(DocxPreviewCapture::Absent),
        #[cfg(unix)]
        Err(err) if err.raw_os_error() == Some(libc::ELOOP) => {
            return Ok(DocxPreviewCapture::Changed);
        }
        Err(err) => return Err(err),
    };

    let before = file.metadata()?;
    if !before.is_file() {
        return Ok(DocxPreviewCapture::Unsupported {
            file_kind: if before.is_dir() {
                FileKind::Directory
            } else {
                FileKind::Other
            },
        });
    }

    let bytes = before.len();
    let version = external_file_range_version(&target_path, &before)?;
    if expected_version.is_some_and(|expected| expected != version) {
        return Ok(DocxPreviewCapture::Changed);
    }
    if bytes > MAX_DOCX_ARCHIVE_BYTES {
        return Ok(DocxPreviewCapture::Invalid {
            bytes,
            reason: DocxInvalidReason::XmlTooLarge,
        });
    }

    let parsed = parse_docx(&file, cancel);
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
    if !path_unchanged {
        return Ok(DocxPreviewCapture::Changed);
    }

    map_parse_result(parsed, version, bytes)
}

fn map_parse_result(
    parsed: Result<crate::docx::ParsedDocx, DocxParseError>,
    version: String,
    bytes: u64,
) -> io::Result<DocxPreviewCapture> {
    match parsed {
        Ok(doc) => Ok(DocxPreviewCapture::Ready(DocxPreviewDocument {
            version,
            bytes,
            markdown: doc.markdown,
            title: doc.title,
            author: doc.author,
            paragraph_count: doc.paragraph_count,
            word_count: doc.word_count,
            truncated: doc.truncated,
        })),
        Err(DocxParseError::Encrypted) => Ok(DocxPreviewCapture::Encrypted { bytes }),
        Err(DocxParseError::Invalid(reason)) => Ok(DocxPreviewCapture::Invalid { bytes, reason }),
        Err(DocxParseError::Cancelled) => Err(error("files_cancelled")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

    fn make_sample_docx(body_text: &str) -> Vec<u8> {
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut zip = ZipWriter::new(&mut cursor);
            let options =
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            let doc = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>{body_text}</w:t></w:r></w:p></w:body></w:document>"#
            );
            zip.start_file("word/document.xml", options).unwrap();
            zip.write_all(doc.as_bytes()).unwrap();
            zip.finish().unwrap();
        }
        cursor.into_inner()
    }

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
    fn workspace_docx_enforces_sandbox_read_policy() {
        let temp = tempfile::tempdir().unwrap();
        let (workspace, dir) = open_test_dir(&temp);
        fs::create_dir_all(workspace.join("secret")).unwrap();
        fs::write(workspace.join("public.docx"), make_sample_docx("Visible")).unwrap();
        fs::write(
            workspace.join("secret/hidden.docx"),
            make_sample_docx("Top Secret"),
        )
        .unwrap();

        let policy = maka_sandbox::filesystem::Policy {
            default: maka_sandbox::filesystem::Access::Deny,
            rules: vec![
                maka_sandbox::filesystem::Rule {
                    path: workspace.clone(),
                    scope: maka_sandbox::filesystem::Scope::Subtree,
                    access: maka_sandbox::filesystem::Access::Read,
                },
                maka_sandbox::filesystem::Rule {
                    path: workspace.join("secret"),
                    scope: maka_sandbox::filesystem::Scope::Subtree,
                    access: maka_sandbox::filesystem::Access::Deny,
                },
            ],
            deny_globs: Vec::new(),
        }
        .compile()
        .unwrap();

        let cancel = AtomicBool::new(false);
        let allowed_path = WorkspacePath::from_bytes(b"public.docx").unwrap();
        let ok = dir
            .read_permitted_docx(&allowed_path, None, Some(&policy), &cancel)
            .expect("allowed docx should succeed");
        match ok {
            DocxPreviewCapture::Ready(doc) => {
                assert_eq!(doc.markdown, "Visible");
                assert_eq!(doc.word_count, 1);
            }
            other => panic!("expected Ready, got {other:?}"),
        }

        let denied_path = WorkspacePath::from_bytes(b"secret/hidden.docx").unwrap();
        let err = dir
            .read_permitted_docx(&denied_path, None, Some(&policy), &cancel)
            .expect_err("denied path must fail permission check");
        assert_eq!(err.to_string(), "files_private");
    }

    #[test]
    fn external_docx_reads_valid_and_reports_absent_or_corrupt() {
        let temp = tempfile::tempdir().unwrap();
        let valid = temp.path().join("report.docx");
        let corrupt = temp.path().join("broken.docx");
        let missing = temp.path().join("missing.docx");
        fs::write(&valid, make_sample_docx("External Preview")).unwrap();
        fs::write(&corrupt, b"not a valid zip").unwrap();

        let cancel = AtomicBool::new(false);
        match Directory::read_external_docx(&valid, None, &cancel).unwrap() {
            DocxPreviewCapture::Ready(doc) => {
                assert_eq!(doc.markdown, "External Preview");
                assert!(!doc.truncated);
            }
            other => panic!("expected Ready, got {other:?}"),
        }

        match Directory::read_external_docx(&corrupt, None, &cancel).unwrap() {
            DocxPreviewCapture::Invalid { reason, .. } => {
                assert_eq!(reason, DocxInvalidReason::CorruptArchive);
            }
            other => panic!("expected Invalid, got {other:?}"),
        }

        assert_eq!(
            Directory::read_external_docx(&missing, None, &cancel).unwrap(),
            DocxPreviewCapture::Absent
        );

        let wrong_version = format!("sha256:{}", "0".repeat(64));
        assert_eq!(
            Directory::read_external_docx(&valid, Some(&wrong_version), &cancel).unwrap(),
            DocxPreviewCapture::Changed
        );
    }
}
