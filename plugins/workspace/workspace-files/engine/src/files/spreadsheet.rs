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

//! Bounded, ZIP-bomb-hardened spreadsheet preview (.xlsx / .xlsm / .xls / .xlsb / .ods).

use super::preview::{same_file, same_version, time};
use super::*;
use calamine::{Data, DataRef, ExcelDateTime, Range, Reader, Xls, XlsOptions, Xlsb, Xlsx};
use cap_fs_ext::MetadataExt;
use cap_std::fs::Metadata;
use chrono::{Datelike, Timelike};
use maka_agent_facts::artifact::content_digest;
use quick_xml::Reader as XmlReader;
use quick_xml::events::Event;
use std::collections::{BTreeMap, HashSet};
use std::io::{BufReader, Read, Seek, SeekFrom};

#[path = "spreadsheet_ods.rs"]
mod ods;

/// Hard cap on raw spreadsheet file size read into memory (32 MiB).
pub const MAX_SPREADSHEET_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// Hard cap on ZIP archive entry count for OOXML/ODS containers.
pub const MAX_ZIP_ENTRIES: usize = 2_048;
/// Hard cap on any single decompressed ZIP entry (64 MiB).
pub const MAX_ZIP_SINGLE_ENTRY_UNCOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;
/// Tighter decompression cap on shared string tables (16 MiB) to bound eager Xlsx::new heap use.
pub const MAX_SHARED_STRINGS_UNCOMPRESSED_BYTES: u64 = 16 * 1024 * 1024;
/// Hard cap on OOXML structural metadata XML entries such as workbook.xml and styles.xml (16 MiB).
pub const MAX_OOXML_METADATA_ENTRY_BYTES: u64 = 16 * 1024 * 1024;
/// Hard cap on OOXML relationship files (4 MiB).
pub const MAX_OOXML_RELS_ENTRY_BYTES: u64 = 4 * 1024 * 1024;
/// Hard cap on total decompressed bytes inspected per preview request (128 MiB).
pub const MAX_ZIP_TOTAL_UNCOMPRESSED_BYTES: u64 = 128 * 1024 * 1024;
/// Hard cap on dense cells materialized across all sheets in legacy .xls workbooks.
pub const MAX_XLS_CELLS: usize = 2_000_000;
/// Maximum number of sheets listed in a preview response.
pub const MAX_SPREADSHEET_SHEETS: usize = 64;
/// Maximum previewable rows per sheet.
pub const MAX_SPREADSHEET_ROWS: u32 = 20_000;
/// Maximum previewable columns per sheet.
pub const MAX_SPREADSHEET_COLS: u32 = 200;
/// Maximum rows returned per preview RPC page.
pub const MAX_SPREADSHEET_PAGE_ROWS: u32 = 1_000;
/// Default rows requested per preview RPC page.
pub const DEFAULT_SPREADSHEET_PAGE_ROWS: u32 = 400;
/// Maximum Unicode scalar values kept per formatted cell.
pub const MAX_SPREADSHEET_CELL_CHARS: usize = 4_096;
/// Soft JSON payload budget per page (512 KiB) so responses stay well below the 2 MiB WebSocket cap.
pub const MAX_SPREADSHEET_PAGE_BYTES: usize = 512 * 1024;
/// Hard JSON byte cap for any single serialized row (512 KiB) to prevent single-row WS overflow.
pub const MAX_SPREADSHEET_SINGLE_ROW_JSON_BYTES: usize = 512 * 1024;
/// Hard memory cap during streaming row accumulation (1 MiB) to defeat shared-string amplification.
const MAX_SPREADSHEET_ACCUMULATED_BYTES: usize = MAX_SPREADSHEET_PAGE_BYTES * 2;
/// Chunk quantum for CancellableCursor reads so blocking parsers observe cancellation promptly.
const CANCELLABLE_READ_QUANTUM: usize = 16 * 1024;

const ZIP_LOCAL_HEADER_MAGIC: &[u8; 4] = b"PK\x03\x04";
const ZIP_EMPTY_ARCHIVE_MAGIC: &[u8; 4] = b"PK\x05\x06";
const ZIP_SPANNED_ARCHIVE_MAGIC: &[u8; 4] = b"PK\x07\x08";
const OLE2_MAGIC: &[u8; 8] = b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpreadsheetReadOptions {
    pub sheet: Option<String>,
    pub row_offset: u32,
    pub row_limit: u32,
    pub expected_version: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentSpreadsheetInvalidReason")]
pub enum SpreadsheetInvalidReason {
    Corrupted,
    PasswordProtected,
    UnsafeArchive,
    UnsupportedFormat,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpreadsheetPreview {
    pub version: String,
    pub file_bytes: u64,
    pub sheets: Vec<String>,
    pub total_sheets: u32,
    pub sheets_truncated: bool,
    pub active_sheet: String,
    pub active_sheet_index: u32,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub row_offset: u32,
    pub total_rows: u32,
    pub total_cols: u32,
    pub rows_truncated: bool,
    pub cols_truncated: bool,
    pub omitted_rows: u32,
    pub omitted_cols: u32,
    pub cells_truncated: bool,
    pub has_more_rows: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpreadsheetCapture {
    Ready(SpreadsheetPreview),
    VersionMismatch {
        current_version: String,
        total_bytes: u64,
    },
    TooLarge {
        bytes: u64,
        max_bytes: u64,
    },
    Invalid {
        reason: SpreadsheetInvalidReason,
        bytes: u64,
    },
    Absent,
    Unsupported {
        file_kind: FileKind,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WorkbookFormat {
    Xlsx,
    Xlsb,
    Xls,
    Ods,
}

enum ExternalTarget {
    Absent,
    Unsupported { file_kind: FileKind },
    Regular { canonical_path: PathBuf },
}

pub(super) enum ParseOutcome {
    Ready(SpreadsheetPreview),
    Invalid(SpreadsheetInvalidReason),
}

/// `Read + Seek` adapter over an in-memory slice that checks `cancel` on every chunk.
///
/// Always returns `io::Error::other(Failure("files_cancelled"))` rather than
/// `io::ErrorKind::Interrupted`, because `quick-xml` retries `ErrorKind::Interrupted` forever.
pub(super) struct CancellableCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
    cancel: &'a AtomicBool,
}

impl<'a> CancellableCursor<'a> {
    pub(super) fn new(bytes: &'a [u8], cancel: &'a AtomicBool) -> Self {
        Self {
            bytes,
            pos: 0,
            cancel,
        }
    }
}

impl Read for CancellableCursor<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        interrupted(self.cancel)?;
        if self.pos >= self.bytes.len() || buf.is_empty() {
            return Ok(0);
        }
        let available = self.bytes.len() - self.pos;
        let n = buf.len().min(available).min(CANCELLABLE_READ_QUANTUM);
        buf[..n].copy_from_slice(&self.bytes[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

impl Seek for CancellableCursor<'_> {
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        interrupted(self.cancel)?;
        let len = self.bytes.len() as i128;
        let next = match style {
            SeekFrom::Start(offset) => offset as i128,
            SeekFrom::End(offset) => len + offset as i128,
            SeekFrom::Current(offset) => self.pos as i128 + offset as i128,
        };
        if next < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid seek to negative position",
            ));
        }
        self.pos = (next as u64).min(self.bytes.len() as u64) as usize;
        Ok(self.pos as u64)
    }
}

impl Directory {
    /// Parse a bounded spreadsheet preview under the workspace read policy and sandbox boundaries.
    pub fn preview_permitted_spreadsheet(
        &self,
        path: &WorkspacePath,
        options: &SpreadsheetReadOptions,
        policy: Option<&maka_sandbox::filesystem::Compiled>,
        cancel: &AtomicBool,
    ) -> io::Result<SpreadsheetCapture> {
        validate_options(options)?;
        self.check_read_policy(path, policy)?;
        expose(self.capture_workspace_spreadsheet(path, options, cancel))
    }

    /// Parse a bounded spreadsheet preview from a Host-local file outside the workspace.
    pub fn preview_external_spreadsheet(
        path: &Path,
        options: &SpreadsheetReadOptions,
        cancel: &AtomicBool,
    ) -> io::Result<SpreadsheetCapture> {
        validate_options(options)?;
        expose(capture_external_spreadsheet(path, options, cancel))
    }

    fn capture_workspace_spreadsheet(
        &self,
        path: &WorkspacePath,
        options: &SpreadsheetReadOptions,
        cancel: &AtomicBool,
    ) -> io::Result<SpreadsheetCapture> {
        interrupted(cancel)?;
        let (directory, name) = match self.file_parent(path, cancel) {
            Ok(parent) => parent,
            Err(reason) if reason.kind() == io::ErrorKind::NotFound => {
                return Ok(SpreadsheetCapture::Absent);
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
                return Ok(SpreadsheetCapture::Absent);
            }
            Err(reason) => return Err(reason),
        };
        let kind = cap_file_kind(&visible);
        if kind != FileKind::File {
            return Ok(SpreadsheetCapture::Unsupported { file_kind: kind });
        }

        let mut file = match target
            .directory
            .open_with(name, crate::workspace::options().read(true))
        {
            Ok(file) => file,
            Err(reason) if reason.kind() == io::ErrorKind::NotFound => {
                directory.validate_inner()?;
                return Ok(SpreadsheetCapture::Absent);
            }
            Err(reason) => return Err(reason),
        };
        let before = file.metadata()?;
        if !same_file(&before, &visible) {
            return self.workspace_spreadsheet_changed(&directory, path, target, name, None);
        }

        let total_bytes = before.len();
        let version = self.spreadsheet_version(&directory, path, &before)?;
        if options
            .expected_version
            .as_deref()
            .is_some_and(|expected| expected != version)
        {
            return Ok(SpreadsheetCapture::VersionMismatch {
                current_version: version,
                total_bytes,
            });
        }
        if total_bytes > MAX_SPREADSHEET_FILE_BYTES {
            return Ok(SpreadsheetCapture::TooLarge {
                bytes: total_bytes,
                max_bytes: MAX_SPREADSHEET_FILE_BYTES,
            });
        }

        let Some(bytes) = read_exact_bounded(&mut file, total_bytes as usize, cancel)? else {
            return self.workspace_spreadsheet_changed(
                &directory,
                path,
                target,
                name,
                Some(&version),
            );
        };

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
            return self.workspace_spreadsheet_changed(
                &directory,
                path,
                target,
                name,
                Some(&version),
            );
        }

        let extension = Path::new(name)
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase);
        match parse_spreadsheet_bytes(&bytes, extension.as_deref(), &version, options, cancel)? {
            ParseOutcome::Ready(preview) => Ok(SpreadsheetCapture::Ready(preview)),
            ParseOutcome::Invalid(reason) => Ok(SpreadsheetCapture::Invalid {
                reason,
                bytes: total_bytes,
            }),
        }
    }

    fn workspace_spreadsheet_changed(
        &self,
        directory: &Self,
        path: &WorkspacePath,
        target: &Anchor,
        name: &std::ffi::OsStr,
        previous_version: Option<&str>,
    ) -> io::Result<SpreadsheetCapture> {
        let current = match target.directory.symlink_metadata(name) {
            Ok(value) => value,
            Err(reason) if reason.kind() == io::ErrorKind::NotFound => {
                directory.validate_inner()?;
                return Ok(SpreadsheetCapture::Absent);
            }
            Err(reason) => return Err(reason),
        };
        directory.validate_inner()?;
        self.validate_inner()?;
        let kind = cap_file_kind(&current);
        if kind != FileKind::File {
            return Ok(SpreadsheetCapture::Unsupported { file_kind: kind });
        }
        let total_bytes = current.len();
        let current_version = self.spreadsheet_version(directory, path, &current)?;
        if previous_version.is_some_and(|prev| prev == current_version) {
            return Err(error("files_changed"));
        }
        Ok(SpreadsheetCapture::VersionMismatch {
            current_version,
            total_bytes,
        })
    }

    fn spreadsheet_version(
        &self,
        directory: &Self,
        path: &WorkspacePath,
        metadata: &Metadata,
    ) -> io::Result<String> {
        Ok(content_digest(
            &serde_json::to_vec(&(
                "spreadsheet-v1",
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

fn capture_external_spreadsheet(
    path: &Path,
    options: &SpreadsheetReadOptions,
    cancel: &AtomicBool,
) -> io::Result<SpreadsheetCapture> {
    interrupted(cancel)?;
    if !path.is_absolute() {
        return Err(error("files_invalid_path"));
    }
    let target_path = match inspect_external_target(path)? {
        ExternalTarget::Absent => return Ok(SpreadsheetCapture::Absent),
        ExternalTarget::Unsupported { file_kind } => {
            return Ok(SpreadsheetCapture::Unsupported { file_kind });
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
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(SpreadsheetCapture::Absent),
        #[cfg(unix)]
        Err(err) if err.raw_os_error() == Some(libc::ELOOP) => {
            return external_spreadsheet_changed(path, None);
        }
        Err(err) => return Err(err),
    };
    let before = file.metadata()?;
    if !before.is_file() {
        return Ok(SpreadsheetCapture::Unsupported {
            file_kind: if before.is_dir() {
                FileKind::Directory
            } else {
                FileKind::Other
            },
        });
    }

    let total_bytes = before.len();
    let version = external_spreadsheet_version(&target_path, &before)?;
    if options
        .expected_version
        .as_deref()
        .is_some_and(|expected| expected != version)
    {
        return Ok(SpreadsheetCapture::VersionMismatch {
            current_version: version,
            total_bytes,
        });
    }
    if total_bytes > MAX_SPREADSHEET_FILE_BYTES {
        return Ok(SpreadsheetCapture::TooLarge {
            bytes: total_bytes,
            max_bytes: MAX_SPREADSHEET_FILE_BYTES,
        });
    }

    let Some(bytes) = read_exact_bounded(&mut file, total_bytes as usize, cancel)? else {
        return external_spreadsheet_changed(path, Some(&version));
    };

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
        return external_spreadsheet_changed(path, Some(&version));
    }

    let extension = target_path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase);
    match parse_spreadsheet_bytes(&bytes, extension.as_deref(), &version, options, cancel)? {
        ParseOutcome::Ready(preview) => Ok(SpreadsheetCapture::Ready(preview)),
        ParseOutcome::Invalid(reason) => Ok(SpreadsheetCapture::Invalid {
            reason,
            bytes: total_bytes,
        }),
    }
}

fn validate_options(options: &SpreadsheetReadOptions) -> io::Result<()> {
    if options.row_limit == 0
        || options.row_limit > MAX_SPREADSHEET_PAGE_ROWS
        || options.row_offset > MAX_SPREADSHEET_ROWS
    {
        return Err(error("files_invalid_range"));
    }
    Ok(())
}

fn parse_spreadsheet_bytes(
    bytes: &[u8],
    extension: Option<&str>,
    version: &str,
    options: &SpreadsheetReadOptions,
    cancel: &AtomicBool,
) -> io::Result<ParseOutcome> {
    interrupted(cancel)?;
    if bytes.is_empty() {
        return Ok(ParseOutcome::Invalid(SpreadsheetInvalidReason::Corrupted));
    }

    let preferred = extension.and_then(format_from_extension);
    let mut candidates = Vec::with_capacity(4);
    if let Some(fmt) = preferred {
        candidates.push(fmt);
    }
    if is_zip_container(bytes) {
        for fmt in [
            WorkbookFormat::Xlsx,
            WorkbookFormat::Xlsb,
            WorkbookFormat::Ods,
        ] {
            if !candidates.contains(&fmt) {
                candidates.push(fmt);
            }
        }
    } else if bytes.starts_with(OLE2_MAGIC) {
        // Encrypted OOXML (.xlsx/.xlsb) is stored inside an OLE2 container with an EncryptedPackage stream.
        for fmt in [WorkbookFormat::Xls, WorkbookFormat::Xlsx] {
            if !candidates.contains(&fmt) {
                candidates.push(fmt);
            }
        }
    } else if preferred.is_none() {
        return Ok(ParseOutcome::Invalid(
            SpreadsheetInvalidReason::UnsupportedFormat,
        ));
    }

    let mut saw_password = false;
    let mut saw_unsafe = false;
    for fmt in candidates {
        interrupted(cancel)?;
        match parse_with_format(bytes, fmt, version, options, cancel)? {
            ParseOutcome::Ready(preview) => return Ok(ParseOutcome::Ready(preview)),
            ParseOutcome::Invalid(SpreadsheetInvalidReason::PasswordProtected) => {
                saw_password = true;
                break;
            }
            ParseOutcome::Invalid(SpreadsheetInvalidReason::UnsafeArchive) => {
                saw_unsafe = true;
                break;
            }
            ParseOutcome::Invalid(_) => {}
        }
    }

    if saw_password {
        Ok(ParseOutcome::Invalid(
            SpreadsheetInvalidReason::PasswordProtected,
        ))
    } else if saw_unsafe {
        Ok(ParseOutcome::Invalid(
            SpreadsheetInvalidReason::UnsafeArchive,
        ))
    } else {
        Ok(ParseOutcome::Invalid(SpreadsheetInvalidReason::Corrupted))
    }
}

fn format_from_extension(ext: &str) -> Option<WorkbookFormat> {
    match ext {
        "xlsx" | "xlsm" | "xlam" => Some(WorkbookFormat::Xlsx),
        "xlsb" => Some(WorkbookFormat::Xlsb),
        "xls" | "xla" => Some(WorkbookFormat::Xls),
        "ods" => Some(WorkbookFormat::Ods),
        _ => None,
    }
}

fn is_zip_container(bytes: &[u8]) -> bool {
    bytes.len() >= 4
        && (bytes.starts_with(ZIP_LOCAL_HEADER_MAGIC)
            || bytes.starts_with(ZIP_EMPTY_ARCHIVE_MAGIC)
            || bytes.starts_with(ZIP_SPANNED_ARCHIVE_MAGIC))
}

/// Unconditionally validate OOXML (.xlsx/.xlsb) ZIP containers before invoking calamine.
///
/// - Rejects SFX / non-zero-offset ZIP preambles so attackers cannot bypass ZIP checks.
/// - Bounds total ZIP entry count and header-declared sizes across the entire central directory.
/// - Streams and enforces strict real-decompression limits on every entry calamine will read
///   (rels, workbook, styles, sharedStrings <= 16 MiB, and the active worksheet <= 64 MiB),
///   skipping unreferenced media assets and inactive sheets on pagination.
fn validate_ooxml_zip_bounds(
    bytes: &[u8],
    requested_sheet: Option<&str>,
    is_xlsb: bool,
    cancel: &AtomicBool,
) -> io::Result<Option<SpreadsheetInvalidReason>> {
    let mut archive = match zip::ZipArchive::new(CancellableCursor::new(bytes, cancel)) {
        Ok(archive) => archive,
        Err(_) => {
            interrupted(cancel)?;
            return Ok(Some(SpreadsheetInvalidReason::Corrupted));
        }
    };
    if archive.offset() != 0 || archive.len() > MAX_ZIP_ENTRIES {
        return Ok(Some(SpreadsheetInvalidReason::UnsafeArchive));
    }

    let mut entry_names = Vec::with_capacity(archive.len());
    for idx in 0..archive.len() {
        interrupted(cancel)?;
        let entry = match archive.by_index_raw(idx) {
            Ok(entry) => entry,
            Err(_) => {
                interrupted(cancel)?;
                return Ok(Some(SpreadsheetInvalidReason::Corrupted));
            }
        };
        if entry.encrypted() {
            return Ok(Some(SpreadsheetInvalidReason::PasswordProtected));
        }
        let Ok(raw_name) = entry.name() else {
            return Ok(Some(SpreadsheetInvalidReason::Corrupted));
        };
        let name = raw_name.into_owned();
        let entry_cap = if name.to_ascii_lowercase().contains("sharedstrings") {
            MAX_SHARED_STRINGS_UNCOMPRESSED_BYTES
        } else {
            MAX_ZIP_SINGLE_ENTRY_UNCOMPRESSED_BYTES
        };
        if entry.size() > entry_cap {
            return Ok(Some(SpreadsheetInvalidReason::UnsafeArchive));
        }
        entry_names.push(name);
    }

    let mut total_uncompressed: u64 = 0;
    let mut verified_entries: HashSet<String> = HashSet::new();

    // 1. Locate officeDocument via _rels/.rels for XLSX.
    // calamine::Xlsb hardcodes xl/workbook.bin and ignores _rels/.rels, so skip redirection for XLSB.
    let mut workbook_path = if is_xlsb {
        "xl/workbook.bin".to_owned()
    } else {
        "xl/workbook.xml".to_owned()
    };
    if !is_xlsb
        && let Some(root_rels_name) = find_zip_entry_case_insensitive(&entry_names, "_rels/.rels")
    {
        let root_rels_bytes = match read_and_verify_zip_entry(
            &mut archive,
            &root_rels_name,
            MAX_OOXML_RELS_ENTRY_BYTES,
            &mut total_uncompressed,
            &mut verified_entries,
            cancel,
        )? {
            Ok(data) => data,
            Err(reason) => return Ok(Some(reason)),
        };
        if let Some(target) = parse_rels_for_office_document(&root_rels_bytes) {
            workbook_path = normalize_zip_path("", &target);
        }
    }

    // 2. Read & verify workbook entry (workbook.xml or workbook.bin).
    let workbook_entry = find_zip_entry_case_insensitive(&entry_names, &workbook_path);
    let mut workbook_xml_bytes: Option<Vec<u8>> = None;
    if let Some(wb_name) = workbook_entry.as_deref() {
        if is_xlsb {
            if let Some(reason) = stream_verify_zip_entry(
                &mut archive,
                wb_name,
                MAX_OOXML_METADATA_ENTRY_BYTES,
                &mut total_uncompressed,
                &mut verified_entries,
                cancel,
            )? {
                return Ok(Some(reason));
            }
        } else {
            match read_and_verify_zip_entry(
                &mut archive,
                wb_name,
                MAX_OOXML_METADATA_ENTRY_BYTES,
                &mut total_uncompressed,
                &mut verified_entries,
                cancel,
            )? {
                Ok(data) => workbook_xml_bytes = Some(data),
                Err(reason) => return Ok(Some(reason)),
            }
        }
    }

    // 3. Parse workbook relationships so even renamed/relocated sharedStrings/styles/theme/externalLinks/worksheets are verified.
    let (wb_dir, wb_file) = split_zip_dir_and_file(&workbook_path);
    let wb_rels_path = if wb_dir.is_empty() {
        format!("_rels/{wb_file}.rels")
    } else {
        format!("{wb_dir}_rels/{wb_file}.rels")
    };

    let mut rels_map: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut shared_strings_paths: Vec<String> = Vec::new();
    let mut metadata_paths: Vec<String> = Vec::new();
    let mut worksheet_paths: Vec<String> = Vec::new();

    if let Some(rels_name) = find_zip_entry_case_insensitive(&entry_names, &wb_rels_path) {
        let rels_bytes = match read_and_verify_zip_entry(
            &mut archive,
            &rels_name,
            MAX_OOXML_RELS_ENTRY_BYTES,
            &mut total_uncompressed,
            &mut verified_entries,
            cancel,
        )? {
            Ok(data) => data,
            Err(reason) => return Ok(Some(reason)),
        };
        for (id, rel_type, target) in parse_ooxml_relationships(&rels_bytes) {
            let resolved = normalize_zip_path(wb_dir, &target);
            let lower_type = rel_type.to_ascii_lowercase();
            let lower_target = target.trim_start_matches('/').to_ascii_lowercase();
            if lower_type.contains("sharedstrings") {
                shared_strings_paths.push(resolved.clone());
            } else if lower_type.contains("styles")
                || lower_type.contains("theme")
                || (is_xlsb
                    && (lower_target.starts_with("externallinks/")
                        || lower_type.contains("externallink")))
            {
                metadata_paths.push(resolved.clone());
            } else if lower_type.contains("worksheet") {
                worksheet_paths.push(resolved.clone());
            }
            rels_map.insert(id, (rel_type, resolved));
        }
    }

    // Also include default paths calamine probes directly (including XLSX theme/theme1.xml).
    for default_sst in [
        format!("{wb_dir}sharedStrings.xml"),
        format!("{wb_dir}sharedStrings.bin"),
    ] {
        if !shared_strings_paths
            .iter()
            .any(|p| p.eq_ignore_ascii_case(&default_sst))
        {
            shared_strings_paths.push(default_sst);
        }
    }
    let mut default_metadata = vec![format!("{wb_dir}styles.xml"), format!("{wb_dir}styles.bin")];
    if !is_xlsb {
        default_metadata.push(format!("{wb_dir}theme/theme1.xml"));
    }
    for default_meta in default_metadata {
        if !metadata_paths
            .iter()
            .any(|p| p.eq_ignore_ascii_case(&default_meta))
        {
            metadata_paths.push(default_meta);
        }
    }

    for sst_path in &shared_strings_paths {
        if let Some(actual) = find_zip_entry_case_insensitive(&entry_names, sst_path)
            && let Some(reason) = stream_verify_zip_entry(
                &mut archive,
                &actual,
                MAX_SHARED_STRINGS_UNCOMPRESSED_BYTES,
                &mut total_uncompressed,
                &mut verified_entries,
                cancel,
            )?
        {
            return Ok(Some(reason));
        }
    }
    for meta_path in &metadata_paths {
        if let Some(actual) = find_zip_entry_case_insensitive(&entry_names, meta_path)
            && let Some(reason) = stream_verify_zip_entry(
                &mut archive,
                &actual,
                MAX_OOXML_METADATA_ENTRY_BYTES,
                &mut total_uncompressed,
                &mut verified_entries,
                cancel,
            )?
        {
            return Ok(Some(reason));
        }
    }

    // 4. Verify the target worksheet entry (for XLSX, only the selected sheet; for XLSB, worksheet entries).
    let mut verified_target_sheet = false;
    if !is_xlsb && let Some(wb_bytes) = workbook_xml_bytes.as_deref() {
        let wb_sheets = parse_workbook_xml_sheets(wb_bytes);
        if !wb_sheets.is_empty() {
            let names: Vec<String> = wb_sheets.iter().map(|(name, _)| name.clone()).collect();
            if let Some((_, _, _, _, active_idx)) = select_sheet(names, requested_sheet)
                && let Some((_, rid)) = wb_sheets.get(active_idx as usize)
                && let Some((_, target_path)) = rels_map.get(rid)
                && let Some(actual) = find_zip_entry_case_insensitive(&entry_names, target_path)
            {
                if let Some(reason) = stream_verify_zip_entry(
                    &mut archive,
                    &actual,
                    MAX_ZIP_SINGLE_ENTRY_UNCOMPRESSED_BYTES,
                    &mut total_uncompressed,
                    &mut verified_entries,
                    cancel,
                )? {
                    return Ok(Some(reason));
                }
                verified_target_sheet = true;
            }
        }
    }

    if !verified_target_sheet {
        if !worksheet_paths.is_empty() {
            for ws_path in &worksheet_paths {
                if let Some(actual) = find_zip_entry_case_insensitive(&entry_names, ws_path)
                    && let Some(reason) = stream_verify_zip_entry(
                        &mut archive,
                        &actual,
                        MAX_ZIP_SINGLE_ENTRY_UNCOMPRESSED_BYTES,
                        &mut total_uncompressed,
                        &mut verified_entries,
                        cancel,
                    )?
                {
                    return Ok(Some(reason));
                }
            }
        } else {
            // Fallback when relationships are missing or non-standard: verify all non-media entries.
            for name in &entry_names {
                let lower = name.to_ascii_lowercase();
                if lower.starts_with("xl/media/") || lower.contains("/media/") {
                    continue;
                }
                let cap = if lower.contains("sharedstrings") {
                    MAX_SHARED_STRINGS_UNCOMPRESSED_BYTES
                } else {
                    MAX_ZIP_SINGLE_ENTRY_UNCOMPRESSED_BYTES
                };
                if let Some(reason) = stream_verify_zip_entry(
                    &mut archive,
                    name,
                    cap,
                    &mut total_uncompressed,
                    &mut verified_entries,
                    cancel,
                )? {
                    return Ok(Some(reason));
                }
            }
        }
    }

    Ok(None)
}

fn stream_verify_zip_entry(
    archive: &mut zip::ZipArchive<CancellableCursor<'_>>,
    name: &str,
    max_entry_bytes: u64,
    total_uncompressed: &mut u64,
    verified_entries: &mut HashSet<String>,
    cancel: &AtomicBool,
) -> io::Result<Option<SpreadsheetInvalidReason>> {
    if !verified_entries.insert(name.to_owned()) {
        return Ok(None);
    }
    let mut entry = match archive.by_name(name) {
        Ok(entry) => entry,
        Err(zip::result::ZipError::UnsupportedArchive(msg))
            if msg.to_ascii_lowercase().contains("password") =>
        {
            return Ok(Some(SpreadsheetInvalidReason::PasswordProtected));
        }
        Err(_) => {
            interrupted(cancel)?;
            return Ok(Some(SpreadsheetInvalidReason::Corrupted));
        }
    };
    if entry.encrypted() {
        return Ok(Some(SpreadsheetInvalidReason::PasswordProtected));
    }
    if entry.size() > max_entry_bytes {
        return Ok(Some(SpreadsheetInvalidReason::UnsafeArchive));
    }
    let mut scratch = [0_u8; 8192];
    let mut entry_bytes: u64 = 0;
    loop {
        interrupted(cancel)?;
        let count = match entry.read(&mut scratch) {
            Ok(n) => n,
            Err(_) => {
                interrupted(cancel)?;
                return Ok(Some(SpreadsheetInvalidReason::Corrupted));
            }
        };
        if count == 0 {
            break;
        }
        entry_bytes = entry_bytes.saturating_add(count as u64);
        *total_uncompressed = total_uncompressed.saturating_add(count as u64);
        if entry_bytes > max_entry_bytes || *total_uncompressed > MAX_ZIP_TOTAL_UNCOMPRESSED_BYTES {
            return Ok(Some(SpreadsheetInvalidReason::UnsafeArchive));
        }
    }
    Ok(None)
}

fn read_and_verify_zip_entry(
    archive: &mut zip::ZipArchive<CancellableCursor<'_>>,
    name: &str,
    max_entry_bytes: u64,
    total_uncompressed: &mut u64,
    verified_entries: &mut HashSet<String>,
    cancel: &AtomicBool,
) -> io::Result<Result<Vec<u8>, SpreadsheetInvalidReason>> {
    verified_entries.insert(name.to_owned());
    let mut entry = match archive.by_name(name) {
        Ok(entry) => entry,
        Err(zip::result::ZipError::UnsupportedArchive(msg))
            if msg.to_ascii_lowercase().contains("password") =>
        {
            return Ok(Err(SpreadsheetInvalidReason::PasswordProtected));
        }
        Err(_) => {
            interrupted(cancel)?;
            return Ok(Err(SpreadsheetInvalidReason::Corrupted));
        }
    };
    if entry.encrypted() {
        return Ok(Err(SpreadsheetInvalidReason::PasswordProtected));
    }
    if entry.size() > max_entry_bytes {
        return Ok(Err(SpreadsheetInvalidReason::UnsafeArchive));
    }
    let mut out = Vec::with_capacity((entry.size() as usize).min(64 * 1024));
    let mut scratch = [0_u8; 8192];
    loop {
        interrupted(cancel)?;
        let count = match entry.read(&mut scratch) {
            Ok(n) => n,
            Err(_) => {
                interrupted(cancel)?;
                return Ok(Err(SpreadsheetInvalidReason::Corrupted));
            }
        };
        if count == 0 {
            break;
        }
        let next_len = (out.len() as u64).saturating_add(count as u64);
        *total_uncompressed = total_uncompressed.saturating_add(count as u64);
        if next_len > max_entry_bytes || *total_uncompressed > MAX_ZIP_TOTAL_UNCOMPRESSED_BYTES {
            return Ok(Err(SpreadsheetInvalidReason::UnsafeArchive));
        }
        out.extend_from_slice(&scratch[..count]);
    }
    Ok(Ok(out))
}

fn find_zip_entry_case_insensitive(entries: &[String], wanted: &str) -> Option<String> {
    let normalized = wanted.trim_start_matches('/');
    entries
        .iter()
        .find(|name| name.eq_ignore_ascii_case(normalized))
        .cloned()
}

fn split_zip_dir_and_file(path: &str) -> (&str, &str) {
    match path.rfind('/') {
        Some(idx) => (&path[..=idx], &path[idx + 1..]),
        None => ("", path),
    }
}

fn normalize_zip_path(base_dir: &str, target: &str) -> String {
    let raw = target.replace('\\', "/");
    let combined = if let Some(abs) = raw.strip_prefix('/') {
        abs.to_owned()
    } else {
        format!("{base_dir}{raw}")
    };
    let mut parts: Vec<&str> = Vec::new();
    for seg in combined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

fn parse_rels_for_office_document(xml: &[u8]) -> Option<String> {
    // Match calamine::Xlsx::read_package_relationships by taking the last matching officeDocument target.
    let mut last_target = None;
    for (_, rel_type, target) in parse_ooxml_relationships(xml) {
        if rel_type
            .to_ascii_lowercase()
            .ends_with("/relationships/officedocument")
        {
            last_target = Some(target);
        }
    }
    last_target
}

fn parse_ooxml_relationships(xml: &[u8]) -> Vec<(String, String, String)> {
    let mut reader = XmlReader::from_reader(BufReader::new(xml));
    let mut buf = Vec::with_capacity(512);
    let mut rels = Vec::new();
    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e))
                if e.local_name().as_ref() == "Relationship" =>
            {
                let mut id = None;
                let mut rel_type = None;
                let mut target = None;
                for attr in e.attributes().flatten() {
                    if let Ok(val) = attr.normalized_value(quick_xml::XmlVersion::default()) {
                        match attr.key.local_name().as_ref() {
                            "Id" => id = Some(val.into_owned()),
                            "Type" => rel_type = Some(val.into_owned()),
                            "Target" => target = Some(val.into_owned()),
                            _ => {}
                        }
                    }
                }
                if let (Some(id), Some(rel_type), Some(target)) = (id, rel_type, target) {
                    rels.push((id, rel_type, target));
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            Ok(_) => {}
        }
    }
    rels
}

fn parse_workbook_xml_sheets(xml: &[u8]) -> Vec<(String, String)> {
    let mut reader = XmlReader::from_reader(BufReader::new(xml));
    let mut buf = Vec::with_capacity(512);
    let mut sheets = Vec::new();
    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) if e.local_name().as_ref() == "sheet" => {
                let mut name = None;
                let mut rid = None;
                for attr in e.attributes().flatten() {
                    if let Ok(val) = attr.normalized_value(quick_xml::XmlVersion::default()) {
                        match attr.key.local_name().as_ref() {
                            "name" => name = Some(val.into_owned()),
                            "id" => rid = Some(val.into_owned()),
                            _ => {}
                        }
                    }
                }
                if let (Some(name), Some(rid)) = (name, rid) {
                    sheets.push((name, rid));
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            Ok(_) => {}
        }
    }
    sheets
}

fn parse_with_format(
    bytes: &[u8],
    format: WorkbookFormat,
    version: &str,
    options: &SpreadsheetReadOptions,
    cancel: &AtomicBool,
) -> io::Result<ParseOutcome> {
    let file_bytes = bytes.len() as u64;
    match format {
        WorkbookFormat::Xlsx => {
            if !bytes.starts_with(OLE2_MAGIC)
                && let Some(reason) =
                    validate_ooxml_zip_bounds(bytes, options.sheet.as_deref(), false, cancel)?
            {
                return Ok(ParseOutcome::Invalid(reason));
            }
            let mut wb = match Xlsx::new(CancellableCursor::new(bytes, cancel)) {
                Ok(wb) => wb,
                Err(calamine::XlsxError::Password) => {
                    return Ok(ParseOutcome::Invalid(
                        SpreadsheetInvalidReason::PasswordProtected,
                    ));
                }
                Err(_) => {
                    interrupted(cancel)?;
                    return Ok(ParseOutcome::Invalid(SpreadsheetInvalidReason::Corrupted));
                }
            };
            let sheet_selection = select_sheet(wb.sheet_names(), options.sheet.as_deref());
            let Some((sheets, total_sheets, sheets_truncated, active_sheet, active_sheet_index)) =
                sheet_selection
            else {
                return Ok(ParseOutcome::Ready(empty_workbook_preview(
                    version,
                    file_bytes,
                    options.row_offset,
                )));
            };
            let mut reader = match wb.worksheet_cells_reader(&active_sheet) {
                Ok(r) => r,
                Err(calamine::XlsxError::NotAWorksheet(_)) => {
                    return Ok(ParseOutcome::Ready(empty_sheet_preview(
                        version,
                        file_bytes,
                        sheets,
                        total_sheets,
                        sheets_truncated,
                        active_sheet,
                        active_sheet_index,
                        options.row_offset,
                    )));
                }
                Err(calamine::XlsxError::Password) => {
                    return Ok(ParseOutcome::Invalid(
                        SpreadsheetInvalidReason::PasswordProtected,
                    ));
                }
                Err(_) => {
                    interrupted(cancel)?;
                    return Ok(ParseOutcome::Invalid(SpreadsheetInvalidReason::Corrupted));
                }
            };

            let mut acc = StreamingSheetAccumulator::new(options.row_offset, options.row_limit);
            let mut scanned = 0_u32;
            loop {
                if scanned & 0x03FF == 0 {
                    interrupted(cancel)?;
                }
                scanned = scanned.wrapping_add(1);
                match reader.next_cell() {
                    Ok(Some(cell)) => {
                        let (row, col) = cell.get_position();
                        acc.push_data_ref(row, col, cell.get_value());
                    }
                    Ok(None) => break,
                    Err(_) => {
                        interrupted(cancel)?;
                        return Ok(ParseOutcome::Invalid(SpreadsheetInvalidReason::Corrupted));
                    }
                }
            }
            Ok(ParseOutcome::Ready(acc.finish(
                version,
                file_bytes,
                sheets,
                total_sheets,
                sheets_truncated,
                active_sheet,
                active_sheet_index,
            )))
        }
        WorkbookFormat::Xlsb => {
            if !bytes.starts_with(OLE2_MAGIC)
                && let Some(reason) =
                    validate_ooxml_zip_bounds(bytes, options.sheet.as_deref(), true, cancel)?
            {
                return Ok(ParseOutcome::Invalid(reason));
            }
            let mut wb = match Xlsb::new(CancellableCursor::new(bytes, cancel)) {
                Ok(wb) => wb,
                Err(calamine::XlsbError::Password) => {
                    return Ok(ParseOutcome::Invalid(
                        SpreadsheetInvalidReason::PasswordProtected,
                    ));
                }
                Err(_) => {
                    interrupted(cancel)?;
                    return Ok(ParseOutcome::Invalid(SpreadsheetInvalidReason::Corrupted));
                }
            };
            let sheet_selection = select_sheet(wb.sheet_names(), options.sheet.as_deref());
            let Some((sheets, total_sheets, sheets_truncated, active_sheet, active_sheet_index)) =
                sheet_selection
            else {
                return Ok(ParseOutcome::Ready(empty_workbook_preview(
                    version,
                    file_bytes,
                    options.row_offset,
                )));
            };
            let mut reader = match wb.worksheet_cells_reader(&active_sheet) {
                Ok(r) => r,
                Err(calamine::XlsbError::Password) => {
                    return Ok(ParseOutcome::Invalid(
                        SpreadsheetInvalidReason::PasswordProtected,
                    ));
                }
                Err(_) => {
                    interrupted(cancel)?;
                    return Ok(ParseOutcome::Invalid(SpreadsheetInvalidReason::Corrupted));
                }
            };
            let mut acc = StreamingSheetAccumulator::new(options.row_offset, options.row_limit);
            let mut scanned = 0_u32;
            loop {
                if scanned & 0x03FF == 0 {
                    interrupted(cancel)?;
                }
                scanned = scanned.wrapping_add(1);
                match reader.next_cell() {
                    Ok(Some(cell)) => {
                        let (row, col) = cell.get_position();
                        acc.push_data_ref(row, col, cell.get_value());
                    }
                    Ok(None) => break,
                    Err(_) => {
                        interrupted(cancel)?;
                        return Ok(ParseOutcome::Invalid(SpreadsheetInvalidReason::Corrupted));
                    }
                }
            }
            Ok(ParseOutcome::Ready(acc.finish(
                version,
                file_bytes,
                sheets,
                total_sheets,
                sheets_truncated,
                active_sheet,
                active_sheet_index,
            )))
        }
        WorkbookFormat::Xls => {
            let mut xls_options = XlsOptions::default();
            xls_options.max_cells = MAX_XLS_CELLS;
            let mut wb =
                match Xls::new_with_options(CancellableCursor::new(bytes, cancel), xls_options) {
                    Ok(wb) => wb,
                    Err(calamine::XlsError::Password) => {
                        return Ok(ParseOutcome::Invalid(
                            SpreadsheetInvalidReason::PasswordProtected,
                        ));
                    }
                    Err(calamine::XlsError::CellLimitExceeded { .. }) => {
                        return Ok(ParseOutcome::Invalid(
                            SpreadsheetInvalidReason::UnsafeArchive,
                        ));
                    }
                    Err(_) => {
                        interrupted(cancel)?;
                        return Ok(ParseOutcome::Invalid(SpreadsheetInvalidReason::Corrupted));
                    }
                };
            let sheet_selection = select_sheet(wb.sheet_names(), options.sheet.as_deref());
            let Some((sheets, total_sheets, sheets_truncated, active_sheet, active_sheet_index)) =
                sheet_selection
            else {
                return Ok(ParseOutcome::Ready(empty_workbook_preview(
                    version,
                    file_bytes,
                    options.row_offset,
                )));
            };
            let range = match wb.worksheet_range(&active_sheet) {
                Ok(r) => r,
                Err(calamine::XlsError::Password) => {
                    return Ok(ParseOutcome::Invalid(
                        SpreadsheetInvalidReason::PasswordProtected,
                    ));
                }
                Err(calamine::XlsError::CellLimitExceeded { .. }) => {
                    return Ok(ParseOutcome::Invalid(
                        SpreadsheetInvalidReason::UnsafeArchive,
                    ));
                }
                Err(_) => {
                    interrupted(cancel)?;
                    return Ok(ParseOutcome::Invalid(SpreadsheetInvalidReason::Corrupted));
                }
            };
            Ok(ParseOutcome::Ready(range_to_preview(
                &range,
                version,
                file_bytes,
                sheets,
                total_sheets,
                sheets_truncated,
                active_sheet,
                active_sheet_index,
                options,
                cancel,
            )?))
        }
        WorkbookFormat::Ods => ods::parse_ods_streaming(bytes, version, options, cancel),
    }
}

fn select_sheet(
    all_sheets: Vec<String>,
    requested: Option<&str>,
) -> Option<(Vec<String>, u32, bool, String, u32)> {
    let total_sheets = all_sheets.len() as u32;
    if all_sheets.is_empty() {
        return None;
    }
    let sheets_truncated = all_sheets.len() > MAX_SPREADSHEET_SHEETS;
    let visible_sheets: Vec<String> = all_sheets
        .into_iter()
        .take(MAX_SPREADSHEET_SHEETS)
        .collect();
    let active_index = requested
        .and_then(|target| visible_sheets.iter().position(|name| name == target))
        .unwrap_or(0);
    let active_sheet = visible_sheets[active_index].clone();
    Some((
        visible_sheets,
        total_sheets,
        sheets_truncated,
        active_sheet,
        active_index as u32,
    ))
}

pub(super) fn empty_workbook_preview(
    version: &str,
    file_bytes: u64,
    row_offset: u32,
) -> SpreadsheetPreview {
    SpreadsheetPreview {
        version: version.to_owned(),
        file_bytes,
        sheets: Vec::new(),
        total_sheets: 0,
        sheets_truncated: false,
        active_sheet: String::new(),
        active_sheet_index: 0,
        headers: Vec::new(),
        rows: Vec::new(),
        row_offset,
        total_rows: 0,
        total_cols: 0,
        rows_truncated: false,
        cols_truncated: false,
        omitted_rows: 0,
        omitted_cols: 0,
        cells_truncated: false,
        has_more_rows: false,
    }
}

#[allow(clippy::too_many_arguments)]
fn empty_sheet_preview(
    version: &str,
    file_bytes: u64,
    sheets: Vec<String>,
    total_sheets: u32,
    sheets_truncated: bool,
    active_sheet: String,
    active_sheet_index: u32,
    row_offset: u32,
) -> SpreadsheetPreview {
    SpreadsheetPreview {
        version: version.to_owned(),
        file_bytes,
        sheets,
        total_sheets,
        sheets_truncated,
        active_sheet,
        active_sheet_index,
        headers: Vec::new(),
        rows: Vec::new(),
        row_offset,
        total_rows: 0,
        total_cols: 0,
        rows_truncated: false,
        cols_truncated: false,
        omitted_rows: 0,
        omitted_cols: 0,
        cells_truncated: false,
        has_more_rows: false,
    }
}

pub(super) struct StreamingSheetAccumulator {
    row_offset: u32,
    row_end: u32,
    page_cells: BTreeMap<u32, Vec<(u32, String)>>,
    row_json_bytes: BTreeMap<u32, usize>,
    accumulated_bytes: usize,
    max_row_in_window: Option<u32>,
    max_col_in_window: Option<u32>,
    max_row_overall: Option<u32>,
    max_col_overall: Option<u32>,
    cells_truncated: bool,
}

impl StreamingSheetAccumulator {
    pub(super) fn new(row_offset: u32, row_limit: u32) -> Self {
        let row_end = row_offset
            .saturating_add(row_limit)
            .min(MAX_SPREADSHEET_ROWS);
        Self {
            row_offset,
            row_end,
            page_cells: BTreeMap::new(),
            row_json_bytes: BTreeMap::new(),
            accumulated_bytes: 0,
            max_row_in_window: None,
            max_col_in_window: None,
            max_row_overall: None,
            max_col_overall: None,
            cells_truncated: false,
        }
    }

    pub(super) fn push_data_ref(&mut self, row: u32, col: u32, value: &DataRef<'_>) {
        if matches!(value, DataRef::Empty) {
            return;
        }
        self.record_coords(row, col);
        if !self.should_buffer_cell(row, col) {
            return;
        }
        let (formatted, truncated) = format_data_ref(value);
        self.store_buffered_cell(row, col, formatted, truncated);
    }

    pub(super) fn push_data(&mut self, row: u32, col: u32, value: &Data) {
        if matches!(value, Data::Empty) {
            return;
        }
        self.record_coords(row, col);
        if !self.should_buffer_cell(row, col) {
            return;
        }
        let (formatted, truncated) = format_data(value);
        self.store_buffered_cell(row, col, formatted, truncated);
    }

    /// Record a repeated ODS cell block in O(1) for out-of-window bounds while capping
    /// materialized cells to the intersection of the requested row window and byte budget.
    pub(super) fn push_repeated_formatted(
        &mut self,
        row_start: u32,
        row_repeat: u32,
        col_start: u32,
        col_repeat: u32,
        raw: &str,
    ) {
        if row_repeat == 0 || col_repeat == 0 || raw.is_empty() {
            return;
        }
        let row_last = row_start.saturating_add(row_repeat - 1);
        let col_last = col_start.saturating_add(col_repeat - 1);
        self.max_row_overall = Some(
            self.max_row_overall
                .map_or(row_last, |prev| prev.max(row_last)),
        );
        self.max_col_overall = Some(
            self.max_col_overall
                .map_or(col_last, |prev| prev.max(col_last)),
        );
        if row_start < MAX_SPREADSHEET_ROWS {
            let max_in_r = row_last.min(MAX_SPREADSHEET_ROWS - 1);
            self.max_row_in_window = Some(
                self.max_row_in_window
                    .map_or(max_in_r, |prev| prev.max(max_in_r)),
            );
        }
        if col_start < MAX_SPREADSHEET_COLS {
            let max_in_c = col_last.min(MAX_SPREADSHEET_COLS - 1);
            self.max_col_in_window = Some(
                self.max_col_in_window
                    .map_or(max_in_c, |prev| prev.max(max_in_c)),
            );
        }

        let vis_r_start = row_start.max(self.row_offset);
        let vis_r_end = row_last.min(self.row_end.saturating_sub(1));
        let vis_c_end = col_last.min(MAX_SPREADSHEET_COLS - 1);
        if vis_r_start > vis_r_end
            || col_start >= MAX_SPREADSHEET_COLS
            || self.row_offset >= self.row_end
        {
            return;
        }

        let (formatted, truncated) = sanitize_and_truncate_cell(raw);
        if formatted.is_empty() {
            return;
        }
        for r in vis_r_start..=vis_r_end {
            if !self.should_buffer_cell(r, col_start) {
                break;
            }
            for c in col_start..=vis_c_end {
                if !self.should_buffer_cell(r, c) {
                    break;
                }
                self.store_buffered_cell(r, c, formatted.clone(), truncated);
            }
        }
    }

    fn should_buffer_cell(&self, row: u32, col: u32) -> bool {
        if row < self.row_offset || row >= self.row_end || col >= MAX_SPREADSHEET_COLS {
            return false;
        }
        if self.accumulated_bytes < MAX_SPREADSHEET_ACCUMULATED_BYTES {
            return true;
        }
        // Once the accumulation cap is reached, only accept cells for rows at or before the
        // currently buffered tail (so out-of-order XML cannot drop earlier rows, while later
        // rows stop allocating immediately).
        self.page_cells
            .keys()
            .next_back()
            .is_none_or(|&tail_row| row <= tail_row)
    }

    fn store_buffered_cell(&mut self, row: u32, col: u32, mut formatted: String, truncated: bool) {
        if truncated {
            self.cells_truncated = true;
        }
        if formatted.is_empty() {
            return;
        }

        // Enforce hard per-row JSON byte cap so even a single 200-column row with heavy escaping
        // can never exceed the WebSocket message limit.
        let current_row_bytes = self.row_json_bytes.get(&row).copied().unwrap_or(0);
        let base_overhead = (MAX_SPREADSHEET_COLS as usize) * 3 + 4;
        let row_budget = MAX_SPREADSHEET_SINGLE_ROW_JSON_BYTES.saturating_sub(base_overhead);
        let remaining_row = row_budget.saturating_sub(current_row_bytes);
        let mut cell_json_bytes = json_escaped_len(&formatted);
        if cell_json_bytes > remaining_row {
            self.cells_truncated = true;
            if remaining_row <= 8 {
                return;
            }
            let (shortened, _) = truncate_to_json_byte_budget(&formatted, remaining_row);
            if shortened.is_empty() {
                return;
            }
            cell_json_bytes = json_escaped_len(&shortened);
            formatted = shortened;
        }

        // If out-of-order XML inserts an earlier row when already at cap, evict trailing rows.
        while self.accumulated_bytes.saturating_add(cell_json_bytes)
            > MAX_SPREADSHEET_ACCUMULATED_BYTES
        {
            let Some(&tail_row) = self.page_cells.keys().next_back() else {
                break;
            };
            if tail_row <= row {
                if row > self.row_offset {
                    return;
                }
                break;
            }
            self.page_cells.remove(&tail_row);
            if let Some(freed) = self.row_json_bytes.remove(&tail_row) {
                self.accumulated_bytes = self.accumulated_bytes.saturating_sub(freed);
            }
        }

        *self.row_json_bytes.entry(row).or_insert(0) += cell_json_bytes;
        self.accumulated_bytes = self.accumulated_bytes.saturating_add(cell_json_bytes);
        self.page_cells
            .entry(row)
            .or_default()
            .push((col, formatted));
    }

    fn record_coords(&mut self, row: u32, col: u32) {
        self.max_row_overall = Some(self.max_row_overall.map_or(row, |prev| prev.max(row)));
        self.max_col_overall = Some(self.max_col_overall.map_or(col, |prev| prev.max(col)));
        if row < MAX_SPREADSHEET_ROWS {
            self.max_row_in_window = Some(self.max_row_in_window.map_or(row, |prev| prev.max(row)));
        }
        if col < MAX_SPREADSHEET_COLS {
            self.max_col_in_window = Some(self.max_col_in_window.map_or(col, |prev| prev.max(col)));
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn finish(
        self,
        version: &str,
        file_bytes: u64,
        sheets: Vec<String>,
        total_sheets: u32,
        sheets_truncated: bool,
        active_sheet: String,
        active_sheet_index: u32,
    ) -> SpreadsheetPreview {
        let total_rows = self
            .max_row_in_window
            .map_or(0, |max_r| max_r.saturating_add(1).min(MAX_SPREADSHEET_ROWS));
        let total_cols = self
            .max_col_in_window
            .map_or(0, |max_c| max_c.saturating_add(1).min(MAX_SPREADSHEET_COLS));

        let rows_truncated = self
            .max_row_overall
            .is_some_and(|max_r| max_r >= MAX_SPREADSHEET_ROWS);
        let cols_truncated = self
            .max_col_overall
            .is_some_and(|max_c| max_c >= MAX_SPREADSHEET_COLS);
        let omitted_rows = if rows_truncated {
            self.max_row_overall
                .unwrap_or(0)
                .saturating_add(1)
                .saturating_sub(MAX_SPREADSHEET_ROWS)
        } else {
            0
        };
        let omitted_cols = if cols_truncated {
            self.max_col_overall
                .unwrap_or(0)
                .saturating_add(1)
                .saturating_sub(MAX_SPREADSHEET_COLS)
        } else {
            0
        };

        let headers = (0..total_cols).map(excel_column_label).collect::<Vec<_>>();
        let page_end = self.row_end.min(total_rows);
        let mut rows = Vec::new();
        let mut payload_bytes: usize = 0;

        if self.row_offset < page_end && total_cols > 0 {
            let col_count = total_cols as usize;
            for r in self.row_offset..page_end {
                let mut row_vec = vec![String::new(); col_count];
                let mut row_bytes = col_count.saturating_mul(3).saturating_add(4);
                if let Some(entries) = self.page_cells.get(&r) {
                    for (col, val) in entries {
                        let c = *col as usize;
                        if c < col_count {
                            row_bytes = row_bytes.saturating_add(json_escaped_len(val));
                            row_vec[c] = val.clone();
                        }
                    }
                }
                if !rows.is_empty()
                    && payload_bytes.saturating_add(row_bytes) > MAX_SPREADSHEET_PAGE_BYTES
                {
                    break;
                }
                payload_bytes = payload_bytes.saturating_add(row_bytes);
                rows.push(row_vec);
            }
        }

        let delivered_end = self.row_offset.saturating_add(rows.len() as u32);
        let has_more_rows = delivered_end < total_rows;

        SpreadsheetPreview {
            version: version.to_owned(),
            file_bytes,
            sheets,
            total_sheets,
            sheets_truncated,
            active_sheet,
            active_sheet_index,
            headers,
            rows,
            row_offset: self.row_offset,
            total_rows,
            total_cols,
            rows_truncated,
            cols_truncated,
            omitted_rows,
            omitted_cols,
            cells_truncated: self.cells_truncated,
            has_more_rows,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn range_to_preview(
    range: &Range<Data>,
    version: &str,
    file_bytes: u64,
    sheets: Vec<String>,
    total_sheets: u32,
    sheets_truncated: bool,
    active_sheet: String,
    active_sheet_index: u32,
    options: &SpreadsheetReadOptions,
    cancel: &AtomicBool,
) -> io::Result<SpreadsheetPreview> {
    let mut acc = StreamingSheetAccumulator::new(options.row_offset, options.row_limit);
    let mut scanned = 0_u32;
    if let Some((start_row, start_col)) = range.start() {
        for (rel_r, rel_c, cell) in range.used_cells() {
            if scanned & 0x03FF == 0 {
                interrupted(cancel)?;
            }
            scanned = scanned.wrapping_add(1);
            let abs_r = start_row.saturating_add(rel_r as u32);
            let abs_c = start_col.saturating_add(rel_c as u32);
            acc.push_data(abs_r, abs_c, cell);
        }
    }
    Ok(acc.finish(
        version,
        file_bytes,
        sheets,
        total_sheets,
        sheets_truncated,
        active_sheet,
        active_sheet_index,
    ))
}

/// Exact serialized JSON string byte length including quotes and escape expansion.
fn json_escaped_len(s: &str) -> usize {
    let mut len = 2_usize;
    for b in s.bytes() {
        len += match b {
            b'"' | b'\\' | 0x08 | 0x0C | b'\n' | b'\r' | b'\t' => 2,
            0x00..=0x1F => 6,
            _ => 1,
        };
    }
    len
}

fn truncate_to_json_byte_budget(s: &str, max_json_bytes: usize) -> (String, bool) {
    let ellipsis_bytes = '…'.len_utf8();
    if max_json_bytes <= 2 + ellipsis_bytes {
        return (String::new(), true);
    }
    let limit = max_json_bytes - 2 - ellipsis_bytes;
    let mut used = 0_usize;
    let mut out = String::new();
    for ch in s.chars() {
        let ch_bytes = if ch.is_ascii() {
            match ch as u8 {
                b'"' | b'\\' | 0x08 | 0x0C | b'\n' | b'\r' | b'\t' => 2,
                0x00..=0x1F => 6,
                _ => 1,
            }
        } else {
            ch.len_utf8()
        };
        if used + ch_bytes > limit {
            out.push('…');
            return (out, true);
        }
        used += ch_bytes;
        out.push(ch);
    }
    (out, false)
}

/// Convert 0-based column index to Excel column label (0 -> A, 25 -> Z, 26 -> AA).
pub fn excel_column_label(mut col: u32) -> String {
    let mut chars = Vec::with_capacity(4);
    loop {
        chars.push((b'A' + (col % 26) as u8) as char);
        if col < 26 {
            break;
        }
        col = col / 26 - 1;
    }
    chars.into_iter().rev().collect()
}

fn format_data_ref(value: &DataRef<'_>) -> (String, bool) {
    match value {
        DataRef::Empty => (String::new(), false),
        DataRef::String(s) => sanitize_and_truncate_cell(s),
        DataRef::SharedString(s) => sanitize_and_truncate_cell(s),
        DataRef::Int(v) => (v.to_string(), false),
        DataRef::Float(v) => (format_excel_float(*v), false),
        DataRef::Bool(b) => (if *b { "TRUE" } else { "FALSE" }.to_owned(), false),
        DataRef::DateTime(dt) => (format_excel_datetime(dt), false),
        DataRef::DateTimeIso(s) => sanitize_and_truncate_cell(&format_iso_datetime(s)),
        DataRef::DurationIso(s) => sanitize_and_truncate_cell(s),
        DataRef::Error(e) => (e.to_string(), false),
    }
}

fn format_data(value: &Data) -> (String, bool) {
    match value {
        Data::Empty => (String::new(), false),
        Data::String(s) => sanitize_and_truncate_cell(s),
        Data::Int(v) => (v.to_string(), false),
        Data::Float(v) => (format_excel_float(*v), false),
        Data::Bool(b) => (if *b { "TRUE" } else { "FALSE" }.to_owned(), false),
        Data::DateTime(dt) => (format_excel_datetime(dt), false),
        Data::DateTimeIso(s) => sanitize_and_truncate_cell(&format_iso_datetime(s)),
        Data::DurationIso(s) => sanitize_and_truncate_cell(s),
        Data::Error(e) => (e.to_string(), false),
    }
}

fn sanitize_and_truncate_cell(raw: &str) -> (String, bool) {
    let mut out = String::with_capacity(raw.len().min(MAX_SPREADSHEET_CELL_CHARS));
    let mut count = 0_usize;
    let mut prev_cr = false;
    for ch in raw.chars() {
        if prev_cr && ch == '\n' {
            prev_cr = false;
            continue;
        }
        prev_cr = ch == '\r';
        let normalized = if ch == '\r' || ch == '\n' { ' ' } else { ch };
        if count >= MAX_SPREADSHEET_CELL_CHARS {
            out.push('…');
            return (out, true);
        }
        out.push(normalized);
        count += 1;
    }
    (out, false)
}

/// Format an Excel floating-point number with 15 significant digits (matching Excel's IEEE-754
/// display precision) to eliminate binary representation noise such as `0.30000000000000004`.
pub fn format_excel_float(value: f64) -> String {
    if !value.is_finite() {
        return value.to_string();
    }
    if value == 0.0 {
        return "0".to_owned();
    }
    let negative = value.is_sign_negative();
    let abs = value.abs();
    let sci = format!("{abs:.14e}");
    let Some((mantissa, exp_str)) = sci.split_once('e') else {
        return value.to_string();
    };
    let Ok(exp) = exp_str.parse::<i32>() else {
        return value.to_string();
    };

    let mut digits = String::with_capacity(16);
    for b in mantissa.bytes() {
        if b.is_ascii_digit() {
            digits.push(b as char);
        }
    }
    while digits.len() > 1 && digits.ends_with('0') {
        digits.pop();
    }

    let mut out = String::with_capacity(24);
    if negative {
        out.push('-');
    }

    if (-6..15).contains(&exp) {
        if exp >= 0 {
            let int_len = (exp as usize) + 1;
            if int_len >= digits.len() {
                out.push_str(&digits);
                for _ in 0..(int_len - digits.len()) {
                    out.push('0');
                }
            } else {
                out.push_str(&digits[..int_len]);
                out.push('.');
                out.push_str(&digits[int_len..]);
            }
        } else {
            out.push_str("0.");
            for _ in 0..((-exp - 1) as usize) {
                out.push('0');
            }
            out.push_str(&digits);
        }
    } else {
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('e');
        out.push_str(&exp.to_string());
    }
    out
}

fn format_excel_datetime(dt: &ExcelDateTime) -> String {
    if dt.is_duration() {
        let total_ms = dt
            .as_duration()
            .map(|d| d.num_milliseconds())
            .unwrap_or_else(|| (dt.as_f64() * 86_400_000.0).round() as i64);
        let sign = if total_ms < 0 { "-" } else { "" };
        let abs_ms = total_ms.unsigned_abs();
        let ms = abs_ms % 1_000;
        let total_secs = abs_ms / 1_000;
        let secs = total_secs % 60;
        let mins = (total_secs / 60) % 60;
        let hours = total_secs / 3_600;
        if ms == 0 {
            return format!("{sign}{hours:02}:{mins:02}:{secs:02}");
        }
        return format!("{sign}{hours:02}:{mins:02}:{secs:02}.{ms:03}");
    }

    let serial = dt.as_f64();
    if (0.0..1.0).contains(&serial) {
        let total_ms = (serial * 86_400_000.0).round() as u64;
        let ms = total_ms % 1_000;
        let total_secs = total_ms / 1_000;
        let secs = total_secs % 60;
        let mins = (total_secs / 60) % 60;
        let hours = total_secs / 3_600;
        if ms == 0 {
            return format!("{hours:02}:{mins:02}:{secs:02}");
        }
        return format!("{hours:02}:{mins:02}:{secs:02}.{ms:03}");
    }

    if let Some(ndt) = dt.as_datetime() {
        let ms = ndt.nanosecond() / 1_000_000;
        if ndt.hour() == 0 && ndt.minute() == 0 && ndt.second() == 0 && ms == 0 {
            return format!("{:04}-{:02}-{:02}", ndt.year(), ndt.month(), ndt.day());
        }
        if ms == 0 {
            return format!(
                "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                ndt.year(),
                ndt.month(),
                ndt.day(),
                ndt.hour(),
                ndt.minute(),
                ndt.second()
            );
        }
        return format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
            ndt.year(),
            ndt.month(),
            ndt.day(),
            ndt.hour(),
            ndt.minute(),
            ndt.second(),
            ms
        );
    }

    let (year, month, day, hour, min, sec, milli) = dt.to_ymd_hms_milli();
    if hour == 0 && min == 0 && sec == 0 && milli == 0 {
        format!("{year:04}-{month:02}-{day:02}")
    } else if milli == 0 {
        format!("{year:04}-{month:02}-{day:02} {hour:02}:{min:02}:{sec:02}")
    } else {
        format!("{year:04}-{month:02}-{day:02} {hour:02}:{min:02}:{sec:02}.{milli:03}")
    }
}

pub(super) fn format_iso_datetime(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(date) = trimmed.strip_suffix("T00:00:00")
        && date.len() == 10
    {
        return date.to_owned();
    }
    if trimmed.len() >= 19
        && trimmed.is_char_boundary(10)
        && trimmed.as_bytes().get(10) == Some(&b'T')
    {
        return format!("{} {}", &trimmed[..10], &trimmed[11..]);
    }
    trimmed.to_owned()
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

fn external_spreadsheet_changed(
    path: &Path,
    previous_version: Option<&str>,
) -> io::Result<SpreadsheetCapture> {
    let canonical_path = match inspect_external_target(path)? {
        ExternalTarget::Absent => return Ok(SpreadsheetCapture::Absent),
        ExternalTarget::Unsupported { file_kind } => {
            return Ok(SpreadsheetCapture::Unsupported { file_kind });
        }
        ExternalTarget::Regular { canonical_path } => canonical_path,
    };
    let meta = match std::fs::symlink_metadata(&canonical_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(SpreadsheetCapture::Absent),
        Err(err) => return Err(err),
    };
    if meta.file_type().is_symlink() {
        return Ok(SpreadsheetCapture::Unsupported {
            file_kind: FileKind::Symlink,
        });
    }
    if !meta.is_file() {
        return Ok(SpreadsheetCapture::Unsupported {
            file_kind: if meta.is_dir() {
                FileKind::Directory
            } else {
                FileKind::Other
            },
        });
    }
    let total_bytes = meta.len();
    let current_version = external_spreadsheet_version(&canonical_path, &meta)?;
    if previous_version.is_some_and(|prev| prev == current_version) {
        return Err(error("files_changed"));
    }
    Ok(SpreadsheetCapture::VersionMismatch {
        current_version,
        total_bytes,
    })
}

fn external_spreadsheet_version(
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
            "spreadsheet-v1",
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
#[path = "spreadsheet_tests.rs"]
mod tests;
