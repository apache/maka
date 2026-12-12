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

use super::capture::{CapturedFile, capture_external_file, read_exact_bounded};
use super::*;
use calamine::{Data, DataRef, ExcelDateTime, Range, Reader, Xls, XlsOptions, Xlsb, Xlsx};
use chrono::{Datelike, Timelike};
use quick_xml::Reader as XmlReader;
use quick_xml::events::Event;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufReader, Read, Seek, SeekFrom};

#[path = "spreadsheet_ods.rs"]
mod ods;

/// Hard cap on raw spreadsheet file size read into memory (32 MiB).
pub const MAX_SPREADSHEET_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// Hard cap on ZIP archive entry count for OOXML/ODS containers.
pub const MAX_ZIP_ENTRIES: usize = 2_048;
/// Decompression cap on shared string tables (32 MiB) to bound eager Xlsx::new/Xlsb::new heap use.
pub const MAX_SHARED_STRINGS_UNCOMPRESSED_BYTES: u64 = 32 * 1024 * 1024;
/// Hard cap on OOXML structural metadata entries such as workbook, styles, theme, and externalLinks (16 MiB).
pub const MAX_OOXML_METADATA_ENTRY_BYTES: u64 = 16 * 1024 * 1024;
/// Hard cap on OOXML relationship files (4 MiB).
pub const MAX_OOXML_RELS_ENTRY_BYTES: u64 = 4 * 1024 * 1024;
/// Hard cap on total decompressed bytes across all eager-loaded OOXML metadata entries (64 MiB).
pub const MAX_OOXML_EAGER_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
/// Hard cap on streaming ODS content.xml decompression (512 MiB) so large multi-sheet workbooks
/// truncate gracefully at 20,000 rows while multi-GiB deflate bombs remain bounded.
pub const MAX_STREAMING_CONTENT_UNCOMPRESSED_BYTES: u64 = 512 * 1024 * 1024;
/// Hard cap on dense cells materialized across all sheets in legacy .xls workbooks.
pub const MAX_XLS_CELLS: usize = 2_000_000;
/// Maximum cells scanned past MAX_SPREADSHEET_ROWS when a sheet omits its <dimension> header.
const MAX_POST_TRUNCATION_CELLS: u32 = 65_536;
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
const SPREADSHEET_VERSION_TAG: &str = "spreadsheet-v1";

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

    /// Parse a bounded spreadsheet preview from already-captured immutable bytes (e.g. session attachments).
    pub fn preview_spreadsheet_bytes(
        bytes: &[u8],
        extension: Option<&str>,
        version: &str,
        options: &SpreadsheetReadOptions,
        cancel: &AtomicBool,
    ) -> io::Result<SpreadsheetCapture> {
        validate_options(options)?;
        let total_bytes = bytes.len() as u64;
        if options
            .expected_version
            .as_deref()
            .is_some_and(|expected| expected != version)
        {
            return Ok(SpreadsheetCapture::VersionMismatch {
                current_version: version.to_owned(),
                total_bytes,
            });
        }
        if total_bytes > MAX_SPREADSHEET_FILE_BYTES {
            return Ok(SpreadsheetCapture::TooLarge {
                bytes: total_bytes,
                max_bytes: MAX_SPREADSHEET_FILE_BYTES,
            });
        }
        expose(parse_captured_bytes(
            bytes,
            extension,
            version,
            total_bytes,
            options,
            cancel,
        ))
    }

    fn capture_workspace_spreadsheet(
        &self,
        path: &WorkspacePath,
        options: &SpreadsheetReadOptions,
        cancel: &AtomicBool,
    ) -> io::Result<SpreadsheetCapture> {
        let captured = self.capture_workspace_file(
            path,
            SPREADSHEET_VERSION_TAG,
            options.expected_version.as_deref(),
            Some(MAX_SPREADSHEET_FILE_BYTES),
            cancel,
            |file, total_bytes| read_exact_bounded(file, total_bytes as usize, cancel),
            || {},
        )?;
        let extension = path.bytes().ok().and_then(|raw| {
            gix::path::from_bstring(raw)
                .ok()?
                .extension()
                .and_then(|ext| ext.to_str())
                .map(str::to_ascii_lowercase)
        });
        finish_captured_spreadsheet(captured, extension.as_deref(), options, cancel)
    }
}

fn capture_external_spreadsheet(
    path: &Path,
    options: &SpreadsheetReadOptions,
    cancel: &AtomicBool,
) -> io::Result<SpreadsheetCapture> {
    let captured = capture_external_file(
        path,
        SPREADSHEET_VERSION_TAG,
        options.expected_version.as_deref(),
        Some(MAX_SPREADSHEET_FILE_BYTES),
        cancel,
        |file, total_bytes, target_path| {
            let Some(bytes) = read_exact_bounded(file, total_bytes as usize, cancel)? else {
                return Ok(None);
            };
            let ext = target_path
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase);
            Ok(Some((bytes, ext)))
        },
        || {},
    )?;
    match captured {
        CapturedFile::Ready {
            value: (bytes, ext),
            version,
            total_bytes,
        } => parse_captured_bytes(
            &bytes,
            ext.as_deref(),
            &version,
            total_bytes,
            options,
            cancel,
        ),
        CapturedFile::VersionMismatch {
            current_version,
            total_bytes,
        } => Ok(SpreadsheetCapture::VersionMismatch {
            current_version,
            total_bytes,
        }),
        CapturedFile::TooLarge { bytes, max_bytes } => {
            Ok(SpreadsheetCapture::TooLarge { bytes, max_bytes })
        }
        CapturedFile::Absent => Ok(SpreadsheetCapture::Absent),
        CapturedFile::Unsupported { file_kind } => {
            Ok(SpreadsheetCapture::Unsupported { file_kind })
        }
    }
}

fn finish_captured_spreadsheet(
    captured: CapturedFile<Vec<u8>>,
    extension: Option<&str>,
    options: &SpreadsheetReadOptions,
    cancel: &AtomicBool,
) -> io::Result<SpreadsheetCapture> {
    match captured {
        CapturedFile::Ready {
            value: bytes,
            version,
            total_bytes,
        } => parse_captured_bytes(&bytes, extension, &version, total_bytes, options, cancel),
        CapturedFile::VersionMismatch {
            current_version,
            total_bytes,
        } => Ok(SpreadsheetCapture::VersionMismatch {
            current_version,
            total_bytes,
        }),
        CapturedFile::TooLarge { bytes, max_bytes } => {
            Ok(SpreadsheetCapture::TooLarge { bytes, max_bytes })
        }
        CapturedFile::Absent => Ok(SpreadsheetCapture::Absent),
        CapturedFile::Unsupported { file_kind } => {
            Ok(SpreadsheetCapture::Unsupported { file_kind })
        }
    }
}

fn parse_captured_bytes(
    bytes: &[u8],
    extension: Option<&str>,
    version: &str,
    total_bytes: u64,
    options: &SpreadsheetReadOptions,
    cancel: &AtomicBool,
) -> io::Result<SpreadsheetCapture> {
    match parse_spreadsheet_bytes(bytes, extension, version, options, cancel)? {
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

/// Normalize a ZIP entry path identically to calamine's ZipPathCache
/// (ASCII lowercase with backslash mapped to forward slash) so validation and calamine
/// always resolve to the exact same entry.
pub(super) fn normalize_zip_path(raw: &[u8]) -> Vec<u8> {
    raw.iter()
        .map(|&byte| match byte {
            b'\\' => b'/',
            _ => byte.to_ascii_lowercase(),
        })
        .collect()
}

fn zip_basename(norm_path: &[u8]) -> &[u8] {
    norm_path.rsplit(|&b| b == b'/').next().unwrap_or(norm_path)
}

/// Validate OOXML (.xlsx/.xlsb) ZIP containers before invoking calamine.
///
/// - Rejects SFX / non-zero-offset ZIP preambles and excessive entry counts.
/// - Rejects encrypted entries and normalized duplicate entry names (preventing ZipPathCache
///   last-wins / backslash-separator shadowing).
/// - Stream-verifies ONLY the eager metadata / sharedStrings entries that Xlsx::new / Xlsb::new
///   load into RAM, skipping xl/media/* and streaming worksheet entries so legitimate large sheets
///   (> 64 MiB XML) truncate gracefully without double decompression on every page scroll.
fn validate_ooxml_zip_bounds(
    bytes: &[u8],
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

    let mut index_by_norm: HashMap<Vec<u8>, usize> = HashMap::with_capacity(archive.len());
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
        let norm = normalize_zip_path(entry.name_raw());
        if index_by_norm.insert(norm, idx).is_some() {
            return Ok(Some(SpreadsheetInvalidReason::UnsafeArchive));
        }
    }

    let mut total_eager: u64 = 0;
    let mut verified_indices: HashSet<usize> = HashSet::new();
    let mut eager_targets: Vec<(usize, u64)> = Vec::new();

    if is_xlsb {
        // calamine::Xlsb::new ignores _rels/.rels and opens fixed paths + xl/externalLinks/*.
        for (path, cap) in [
            (
                b"xl/sharedstrings.bin".as_slice(),
                MAX_SHARED_STRINGS_UNCOMPRESSED_BYTES,
            ),
            (b"xl/styles.bin".as_slice(), MAX_OOXML_METADATA_ENTRY_BYTES),
            (
                b"xl/_rels/workbook.bin.rels".as_slice(),
                MAX_OOXML_RELS_ENTRY_BYTES,
            ),
            (
                b"xl/workbook.bin".as_slice(),
                MAX_OOXML_METADATA_ENTRY_BYTES,
            ),
        ] {
            if let Some(&idx) = index_by_norm.get(path) {
                eager_targets.push((idx, cap));
            }
        }
        for (norm, &idx) in &index_by_norm {
            if norm.starts_with(b"xl/externallinks/") {
                eager_targets.push((idx, MAX_OOXML_METADATA_ENTRY_BYTES));
            }
        }
    } else {
        // For XLSX, inspect _rels/.rels first only to catch any custom officeDocument filename.
        let mut custom_office_doc: Option<Vec<u8>> = None;
        if let Some(&rels_idx) = index_by_norm.get(b"_rels/.rels".as_slice()) {
            verified_indices.insert(rels_idx);
            match read_and_verify_zip_entry_by_index(
                &mut archive,
                rels_idx,
                MAX_OOXML_RELS_ENTRY_BYTES,
                &mut total_eager,
                cancel,
            )? {
                ZipEntryRead::Bytes(rels_bytes) => {
                    custom_office_doc = parse_rels_for_office_document(&rels_bytes);
                }
                ZipEntryRead::Invalid(reason) => return Ok(Some(reason)),
            }
        }

        for (norm, &idx) in &index_by_norm {
            if verified_indices.contains(&idx) {
                continue;
            }
            let base = zip_basename(norm);
            let cap = if norm.ends_with(b".rels") {
                Some(MAX_OOXML_RELS_ENTRY_BYTES)
            } else if base == b"sharedstrings.xml" {
                Some(MAX_SHARED_STRINGS_UNCOMPRESSED_BYTES)
            } else if matches!(base, b"styles.xml" | b"theme1.xml" | b"workbook.xml")
                || custom_office_doc.as_deref() == Some(norm.as_slice())
            {
                Some(MAX_OOXML_METADATA_ENTRY_BYTES)
            } else {
                None
            };
            if let Some(limit) = cap {
                eager_targets.push((idx, limit));
            }
        }
    }

    eager_targets.sort_unstable_by_key(|&(idx, _)| idx);
    for (idx, cap) in eager_targets {
        if !verified_indices.insert(idx) {
            continue;
        }
        if let Some(reason) =
            stream_verify_zip_entry_by_index(&mut archive, idx, cap, &mut total_eager, cancel)?
        {
            return Ok(Some(reason));
        }
    }

    Ok(None)
}

enum ZipEntryRead {
    Bytes(Vec<u8>),
    Invalid(SpreadsheetInvalidReason),
}

fn read_and_verify_zip_entry_by_index(
    archive: &mut zip::ZipArchive<CancellableCursor<'_>>,
    idx: usize,
    entry_cap: u64,
    total_eager: &mut u64,
    cancel: &AtomicBool,
) -> io::Result<ZipEntryRead> {
    let mut entry = match archive.by_index(idx) {
        Ok(entry) => entry,
        Err(zip::result::ZipError::UnsupportedArchive(msg))
            if msg.to_ascii_lowercase().contains("password") =>
        {
            return Ok(ZipEntryRead::Invalid(
                SpreadsheetInvalidReason::PasswordProtected,
            ));
        }
        Err(_) => {
            interrupted(cancel)?;
            return Ok(ZipEntryRead::Invalid(SpreadsheetInvalidReason::Corrupted));
        }
    };
    if entry.size() > entry_cap {
        return Ok(ZipEntryRead::Invalid(
            SpreadsheetInvalidReason::UnsafeArchive,
        ));
    }
    let mut out = Vec::with_capacity((entry.size() as usize).min(64 * 1024));
    let mut buf = [0_u8; 16 * 1024];
    let mut entry_bytes: u64 = 0;
    loop {
        interrupted(cancel)?;
        let n = match entry.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => {
                interrupted(cancel)?;
                return Ok(ZipEntryRead::Invalid(SpreadsheetInvalidReason::Corrupted));
            }
        };
        entry_bytes = entry_bytes.saturating_add(n as u64);
        *total_eager = total_eager.saturating_add(n as u64);
        if entry_bytes > entry_cap || *total_eager > MAX_OOXML_EAGER_TOTAL_BYTES {
            return Ok(ZipEntryRead::Invalid(
                SpreadsheetInvalidReason::UnsafeArchive,
            ));
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(ZipEntryRead::Bytes(out))
}

fn stream_verify_zip_entry_by_index(
    archive: &mut zip::ZipArchive<CancellableCursor<'_>>,
    idx: usize,
    entry_cap: u64,
    total_eager: &mut u64,
    cancel: &AtomicBool,
) -> io::Result<Option<SpreadsheetInvalidReason>> {
    let mut entry = match archive.by_index(idx) {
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
    if entry.size() > entry_cap {
        return Ok(Some(SpreadsheetInvalidReason::UnsafeArchive));
    }
    let mut buf = [0_u8; 16 * 1024];
    let mut entry_bytes: u64 = 0;
    loop {
        interrupted(cancel)?;
        let n = match entry.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => {
                interrupted(cancel)?;
                return Ok(Some(SpreadsheetInvalidReason::Corrupted));
            }
        };
        entry_bytes = entry_bytes.saturating_add(n as u64);
        *total_eager = total_eager.saturating_add(n as u64);
        if entry_bytes > entry_cap || *total_eager > MAX_OOXML_EAGER_TOTAL_BYTES {
            return Ok(Some(SpreadsheetInvalidReason::UnsafeArchive));
        }
    }
    Ok(None)
}

/// Match calamine::Xlsx::read_package_relationships semantics: scan all <Relationship>
/// entries and keep the LAST target whose Type ends with /relationships/officeDocument.
fn parse_rels_for_office_document(xml: &[u8]) -> Option<Vec<u8>> {
    let mut reader = XmlReader::from_reader(BufReader::new(xml));
    let mut buf = Vec::with_capacity(512);
    let mut office_doc = None;
    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Empty(e)) | Ok(Event::Start(e))
                if e.local_name().as_ref() == "Relationship" =>
            {
                let mut rel_type = None;
                let mut target = None;
                for attr in e.attributes().flatten() {
                    let key = attr.key.as_ref();
                    if key == "Type" {
                        rel_type = Some(attr.value.into_owned());
                    } else if key == "Target" {
                        target = Some(attr.value.into_owned());
                    }
                }
                if let (Some(ty), Some(tgt)) = (rel_type, target)
                    && ty
                        .to_ascii_lowercase()
                        .ends_with("/relationships/officedocument")
                {
                    let trimmed = tgt.trim_start_matches(['/', '\\']);
                    office_doc = Some(normalize_zip_path(trimmed.as_bytes()));
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    office_doc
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
                && let Some(reason) = validate_ooxml_zip_bounds(bytes, false, cancel)?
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

            let declared_dims = reader.dimensions();
            let mut acc = StreamingSheetAccumulator::new(options.row_offset, options.row_limit);
            let mut scanned = 0_u32;
            let mut post_truncation_cells = 0_u32;
            loop {
                if scanned & 0x03FF == 0 {
                    interrupted(cancel)?;
                }
                scanned = scanned.wrapping_add(1);
                match reader.next_cell() {
                    Ok(Some(cell)) => {
                        let (row, col) = cell.get_position();
                        let value = cell.get_value();
                        acc.push_data_ref(row, col, value);
                        if !matches!(value, DataRef::Empty) && row >= MAX_SPREADSHEET_ROWS {
                            if declared_dims.end.0 >= row {
                                acc.note_declared_max_row(declared_dims.end.0);
                                break;
                            }
                            post_truncation_cells = post_truncation_cells.saturating_add(1);
                            if post_truncation_cells >= MAX_POST_TRUNCATION_CELLS {
                                break;
                            }
                        }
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
                && let Some(reason) = validate_ooxml_zip_bounds(bytes, true, cancel)?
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
            let declared_dims = reader.dimensions();
            let mut acc = StreamingSheetAccumulator::new(options.row_offset, options.row_limit);
            let mut scanned = 0_u32;
            let mut post_truncation_cells = 0_u32;
            loop {
                if scanned & 0x03FF == 0 {
                    interrupted(cancel)?;
                }
                scanned = scanned.wrapping_add(1);
                match reader.next_cell() {
                    Ok(Some(cell)) => {
                        let (row, col) = cell.get_position();
                        let value = cell.get_value();
                        acc.push_data_ref(row, col, value);
                        if !matches!(value, DataRef::Empty) && row >= MAX_SPREADSHEET_ROWS {
                            if declared_dims.end.0 >= row {
                                acc.note_declared_max_row(declared_dims.end.0);
                                break;
                            }
                            post_truncation_cells = post_truncation_cells.saturating_add(1);
                            if post_truncation_cells >= MAX_POST_TRUNCATION_CELLS {
                                break;
                            }
                        }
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

    /// Record a declared sheet max row (from <dimension> / BrtWsDim) only after streaming
    /// confirms real cells exist at or past MAX_SPREADSHEET_ROWS.
    pub(super) fn note_declared_max_row(&mut self, max_row: u32) {
        self.max_row_overall = Some(
            self.max_row_overall
                .map_or(max_row, |prev| prev.max(max_row)),
        );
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

#[cfg(test)]
#[path = "spreadsheet_tests.rs"]
mod tests;
