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

//! Bounded streaming OpenDocument Spreadsheet (.ods) parser.
//!
//! Avoids eager full-workbook dense Range materialization and unbounded
//! `table:number-rows-repeated` / `table:number-columns-repeated` expansion.

use super::{
    CancellableCursor, MAX_SPREADSHEET_SHEETS, MAX_STREAMING_CONTENT_UNCOMPRESSED_BYTES,
    MAX_ZIP_ENTRIES, ParseOutcome, SpreadsheetInvalidReason, SpreadsheetReadOptions,
    StreamingSheetAccumulator, empty_workbook_preview, format_excel_float, format_iso_datetime,
    normalize_zip_path,
};
use crate::files::interrupted;
use quick_xml::Reader as XmlReader;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::QName;
use std::collections::HashMap;
use std::io::{self, BufReader, Read};
use std::sync::atomic::AtomicBool;

const MAX_ODS_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;
const MAX_ODS_CONTENT_XML_BYTES: u64 = MAX_STREAMING_CONTENT_UNCOMPRESSED_BYTES;
const MAX_ODS_CELL_TEXT_ACCUM_BYTES: usize = 32 * 1024;

/// Wrapper enforcing a hard uncompressed byte cap while streaming a ZIP entry.
struct BoundedZipReader<'a, R> {
    inner: R,
    remaining: u64,
    exceeded: bool,
    cancel: &'a AtomicBool,
}

impl<'a, R: Read> BoundedZipReader<'a, R> {
    fn new(inner: R, limit: u64, cancel: &'a AtomicBool) -> Self {
        Self {
            inner,
            remaining: limit,
            exceeded: false,
            cancel,
        }
    }
}

impl<R: Read> Read for BoundedZipReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        interrupted(self.cancel)?;
        if self.exceeded {
            return Err(io::Error::other("ods_limit_exceeded"));
        }
        let max_chunk = (buf.len() as u64).min(self.remaining.saturating_add(1)) as usize;
        let count = self.inner.read(&mut buf[..max_chunk])?;
        if count as u64 > self.remaining {
            self.exceeded = true;
            return Err(io::Error::other("ods_limit_exceeded"));
        }
        self.remaining -= count as u64;
        Ok(count)
    }
}

pub(super) fn parse_ods_streaming(
    bytes: &[u8],
    version: &str,
    options: &SpreadsheetReadOptions,
    cancel: &AtomicBool,
) -> io::Result<ParseOutcome> {
    interrupted(cancel)?;
    let file_bytes = bytes.len() as u64;

    let mut archive = match zip::ZipArchive::new(CancellableCursor::new(bytes, cancel)) {
        Ok(archive) => archive,
        Err(_) => {
            interrupted(cancel)?;
            return Ok(ParseOutcome::Invalid(SpreadsheetInvalidReason::Corrupted));
        }
    };
    if archive.offset() != 0 || archive.len() > MAX_ZIP_ENTRIES {
        return Ok(ParseOutcome::Invalid(
            SpreadsheetInvalidReason::UnsafeArchive,
        ));
    }

    // Reject encrypted entries and normalized duplicate entry names; skip unrelated media sizes
    // because only META-INF/manifest.xml and streaming content.xml are ever decompressed.
    let mut index_by_norm: HashMap<Vec<u8>, usize> = HashMap::with_capacity(archive.len());
    for idx in 0..archive.len() {
        interrupted(cancel)?;
        let entry = match archive.by_index_raw(idx) {
            Ok(entry) => entry,
            Err(_) => {
                interrupted(cancel)?;
                return Ok(ParseOutcome::Invalid(SpreadsheetInvalidReason::Corrupted));
            }
        };
        if entry.encrypted() {
            return Ok(ParseOutcome::Invalid(
                SpreadsheetInvalidReason::PasswordProtected,
            ));
        }
        let norm = normalize_zip_path(entry.name_raw());
        if index_by_norm.insert(norm, idx).is_some() {
            return Ok(ParseOutcome::Invalid(
                SpreadsheetInvalidReason::UnsafeArchive,
            ));
        }
    }

    if let Some(&manifest_idx) = index_by_norm.get(b"meta-inf/manifest.xml".as_slice())
        && let Some(reason) = check_ods_manifest_encryption(&mut archive, manifest_idx, cancel)?
    {
        return Ok(ParseOutcome::Invalid(reason));
    }

    let Some(&content_idx) = index_by_norm.get(b"content.xml".as_slice()) else {
        return Ok(ParseOutcome::Invalid(SpreadsheetInvalidReason::Corrupted));
    };

    // First pass: collect sheet names and stream-parse the requested sheet (or first sheet).
    let first_pass = stream_ods_content(
        &mut archive,
        content_idx,
        options.sheet.as_deref(),
        options,
        cancel,
    )?;
    let (sheets, total_sheets, sheets_truncated, matched_target, acc) = match first_pass {
        OdsPassOutcome::Ok(data) => data,
        OdsPassOutcome::Invalid(reason) => return Ok(ParseOutcome::Invalid(reason)),
    };

    if sheets.is_empty() {
        return Ok(ParseOutcome::Ready(empty_workbook_preview(
            version,
            file_bytes,
            options.row_offset,
        )));
    }

    if let Some((active_sheet, active_sheet_index)) = matched_target {
        return Ok(ParseOutcome::Ready(acc.finish(
            version,
            file_bytes,
            sheets,
            total_sheets,
            sheets_truncated,
            active_sheet,
            active_sheet_index,
        )));
    }

    // Requested sheet name was not found in the first 64 sheets; fall back to the first sheet.
    let fallback_name = sheets[0].clone();
    let second_pass = stream_ods_content(
        &mut archive,
        content_idx,
        Some(fallback_name.as_str()),
        options,
        cancel,
    )?;
    let (sheets2, total_sheets2, sheets_truncated2, matched2, acc2) = match second_pass {
        OdsPassOutcome::Ok(data) => data,
        OdsPassOutcome::Invalid(reason) => return Ok(ParseOutcome::Invalid(reason)),
    };
    let (active_sheet, active_sheet_index) = matched2.unwrap_or((fallback_name, 0));
    Ok(ParseOutcome::Ready(acc2.finish(
        version,
        file_bytes,
        sheets2,
        total_sheets2,
        sheets_truncated2,
        active_sheet,
        active_sheet_index,
    )))
}

fn check_ods_manifest_encryption(
    archive: &mut zip::ZipArchive<CancellableCursor<'_>>,
    manifest_idx: usize,
    cancel: &AtomicBool,
) -> io::Result<Option<SpreadsheetInvalidReason>> {
    let entry = match archive.by_index(manifest_idx) {
        Ok(entry) => entry,
        Err(_) => {
            interrupted(cancel)?;
            return Ok(Some(SpreadsheetInvalidReason::Corrupted));
        }
    };
    if entry.size() > MAX_ODS_MANIFEST_BYTES {
        return Ok(Some(SpreadsheetInvalidReason::UnsafeArchive));
    }
    let bounded = BoundedZipReader::new(entry, MAX_ODS_MANIFEST_BYTES, cancel);
    let mut reader = XmlReader::from_reader(BufReader::new(bounded));
    let mut buf = Vec::with_capacity(512);
    loop {
        interrupted(cancel)?;
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                if e.name() == QName("manifest:encryption-data")
                    || e.local_name().as_ref() == "encryption-data"
                {
                    return Ok(Some(SpreadsheetInvalidReason::PasswordProtected));
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => {
                interrupted(cancel)?;
                if reader.get_ref().get_ref().exceeded {
                    return Ok(Some(SpreadsheetInvalidReason::UnsafeArchive));
                }
                return Ok(Some(SpreadsheetInvalidReason::Corrupted));
            }
            Ok(_) => {}
        }
    }
    Ok(None)
}

enum OdsPassOutcome {
    Ok(
        (
            Vec<String>,
            u32,
            bool,
            Option<(String, u32)>,
            StreamingSheetAccumulator,
        ),
    ),
    Invalid(SpreadsheetInvalidReason),
}

fn stream_ods_content(
    archive: &mut zip::ZipArchive<CancellableCursor<'_>>,
    content_idx: usize,
    requested_sheet: Option<&str>,
    options: &SpreadsheetReadOptions,
    cancel: &AtomicBool,
) -> io::Result<OdsPassOutcome> {
    let entry = match archive.by_index(content_idx) {
        Ok(entry) => entry,
        Err(_) => {
            interrupted(cancel)?;
            return Ok(OdsPassOutcome::Invalid(SpreadsheetInvalidReason::Corrupted));
        }
    };
    if entry.size() > MAX_ODS_CONTENT_XML_BYTES {
        return Ok(OdsPassOutcome::Invalid(
            SpreadsheetInvalidReason::UnsafeArchive,
        ));
    }

    let bounded = BoundedZipReader::new(entry, MAX_ODS_CONTENT_XML_BYTES, cancel);
    let mut reader = XmlReader::from_reader(BufReader::new(bounded));
    reader.config_mut().trim_text(false);

    let mut sheets = Vec::new();
    let mut total_sheets: u32 = 0;
    let mut sheets_truncated = false;
    let mut matched_target: Option<(String, u32)> = None;
    let mut acc = StreamingSheetAccumulator::new(options.row_offset, options.row_limit);

    let mut in_spreadsheet = false;
    let mut table_depth: usize = 0;
    let mut buf = Vec::with_capacity(1024);

    loop {
        interrupted(cancel)?;
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                if e.local_name().as_ref() == "spreadsheet" {
                    in_spreadsheet = true;
                } else if in_spreadsheet && e.local_name().as_ref() == "table" {
                    table_depth += 1;
                    if table_depth == 1 {
                        let sheet_name = attr_value(&e, "name")
                            .unwrap_or_else(|| format!("Sheet {}", total_sheets + 1));
                        let index = total_sheets;
                        total_sheets = total_sheets.saturating_add(1);
                        let visible = if sheets.len() < MAX_SPREADSHEET_SHEETS {
                            sheets.push(sheet_name.clone());
                            true
                        } else {
                            sheets_truncated = true;
                            false
                        };
                        let should_parse = visible
                            && matched_target.is_none()
                            && match requested_sheet {
                                Some(target) => sheet_name == target,
                                None => index == 0,
                            };
                        if should_parse {
                            matched_target = Some((sheet_name, index));
                            if let Some(reason) = parse_ods_table(&mut reader, &mut acc, cancel)? {
                                return Ok(OdsPassOutcome::Invalid(reason));
                            }
                            table_depth = 0;
                        } else if let Some(reason) = skip_element(&mut reader, "table", cancel)? {
                            return Ok(OdsPassOutcome::Invalid(reason));
                        } else {
                            table_depth = 0;
                        }
                    }
                }
            }
            Ok(Event::Empty(e)) => {
                if in_spreadsheet && e.local_name().as_ref() == "table" && table_depth == 0 {
                    let sheet_name = attr_value(&e, "name")
                        .unwrap_or_else(|| format!("Sheet {}", total_sheets + 1));
                    let index = total_sheets;
                    total_sheets = total_sheets.saturating_add(1);
                    let visible = if sheets.len() < MAX_SPREADSHEET_SHEETS {
                        sheets.push(sheet_name.clone());
                        true
                    } else {
                        sheets_truncated = true;
                        false
                    };
                    if visible
                        && matched_target.is_none()
                        && match requested_sheet {
                            Some(target) => sheet_name == target,
                            None => index == 0,
                        }
                    {
                        matched_target = Some((sheet_name, index));
                    }
                }
            }
            Ok(Event::End(e)) => {
                if e.local_name().as_ref() == "spreadsheet" {
                    in_spreadsheet = false;
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => {
                interrupted(cancel)?;
                if reader.get_ref().get_ref().exceeded {
                    return Ok(OdsPassOutcome::Invalid(
                        SpreadsheetInvalidReason::UnsafeArchive,
                    ));
                }
                return Ok(OdsPassOutcome::Invalid(SpreadsheetInvalidReason::Corrupted));
            }
            Ok(_) => {}
        }
    }

    Ok(OdsPassOutcome::Ok((
        sheets,
        total_sheets,
        sheets_truncated,
        matched_target,
        acc,
    )))
}

fn skip_element<R: Read>(
    reader: &mut XmlReader<BufReader<BoundedZipReader<'_, R>>>,
    local_name: &str,
    cancel: &AtomicBool,
) -> io::Result<Option<SpreadsheetInvalidReason>> {
    let mut depth: usize = 1;
    let mut buf = Vec::with_capacity(512);
    while depth > 0 {
        interrupted(cancel)?;
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) if e.local_name().as_ref() == local_name => {
                depth += 1;
            }
            Ok(Event::End(e)) if e.local_name().as_ref() == local_name => {
                depth -= 1;
            }
            Ok(Event::Eof) => return Ok(Some(SpreadsheetInvalidReason::Corrupted)),
            Err(_) => {
                interrupted(cancel)?;
                if reader.get_ref().get_ref().exceeded {
                    return Ok(Some(SpreadsheetInvalidReason::UnsafeArchive));
                }
                return Ok(Some(SpreadsheetInvalidReason::Corrupted));
            }
            Ok(_) => {}
        }
    }
    Ok(None)
}

fn parse_ods_table<R: Read>(
    reader: &mut XmlReader<BufReader<BoundedZipReader<'_, R>>>,
    acc: &mut StreamingSheetAccumulator,
    cancel: &AtomicBool,
) -> io::Result<Option<SpreadsheetInvalidReason>> {
    let mut row_idx: u32 = 0;
    let mut nested_table_depth: usize = 0;
    let mut buf = Vec::with_capacity(1024);

    loop {
        interrupted(cancel)?;
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let local = e.local_name();
                if local.as_ref() == "table" {
                    nested_table_depth += 1;
                } else if nested_table_depth == 0 && local.as_ref() == "table-row" {
                    let row_repeat = parse_repeat_attr(&e, "number-rows-repeated");
                    if let Some(reason) = parse_ods_row(reader, row_idx, row_repeat, acc, cancel)? {
                        return Ok(Some(reason));
                    }
                    row_idx = row_idx.saturating_add(row_repeat);
                }
            }
            Ok(Event::Empty(e)) => {
                if nested_table_depth == 0 && e.local_name().as_ref() == "table-row" {
                    let row_repeat = parse_repeat_attr(&e, "number-rows-repeated");
                    row_idx = row_idx.saturating_add(row_repeat);
                }
            }
            Ok(Event::End(e)) => {
                if e.local_name().as_ref() == "table" {
                    if nested_table_depth == 0 {
                        break;
                    }
                    nested_table_depth -= 1;
                }
            }
            Ok(Event::Eof) => return Ok(Some(SpreadsheetInvalidReason::Corrupted)),
            Err(_) => {
                interrupted(cancel)?;
                if reader.get_ref().get_ref().exceeded {
                    return Ok(Some(SpreadsheetInvalidReason::UnsafeArchive));
                }
                return Ok(Some(SpreadsheetInvalidReason::Corrupted));
            }
            Ok(_) => {}
        }
    }
    Ok(None)
}

fn parse_ods_row<R: Read>(
    reader: &mut XmlReader<BufReader<BoundedZipReader<'_, R>>>,
    row_start: u32,
    row_repeat: u32,
    acc: &mut StreamingSheetAccumulator,
    cancel: &AtomicBool,
) -> io::Result<Option<SpreadsheetInvalidReason>> {
    let mut col_idx: u32 = 0;
    let mut buf = Vec::with_capacity(1024);

    loop {
        interrupted(cancel)?;
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let local = e.local_name();
                if local.as_ref() == "table-cell" || local.as_ref() == "covered-table-cell" {
                    let col_repeat = parse_repeat_attr(&e, "number-columns-repeated");
                    let value_type = attr_value(&e, "value-type");
                    let raw_value = attr_value(&e, "value");
                    let bool_value = attr_value(&e, "boolean-value");
                    let date_value = attr_value(&e, "date-value");
                    let time_value = attr_value(&e, "time-value");

                    let (text_content, err) = read_ods_cell_text(reader, local.as_ref(), cancel)?;
                    if let Some(reason) = err {
                        return Ok(Some(reason));
                    }

                    if let Some(formatted) = format_ods_cell(
                        value_type.as_deref(),
                        raw_value.as_deref(),
                        bool_value.as_deref(),
                        date_value.as_deref(),
                        time_value.as_deref(),
                        &text_content,
                    ) {
                        acc.push_repeated_formatted(
                            row_start, row_repeat, col_idx, col_repeat, &formatted,
                        );
                    }
                    col_idx = col_idx.saturating_add(col_repeat);
                }
            }
            Ok(Event::Empty(e)) => {
                let local = e.local_name();
                if local.as_ref() == "table-cell" || local.as_ref() == "covered-table-cell" {
                    let col_repeat = parse_repeat_attr(&e, "number-columns-repeated");
                    let value_type = attr_value(&e, "value-type");
                    let raw_value = attr_value(&e, "value");
                    let bool_value = attr_value(&e, "boolean-value");
                    let date_value = attr_value(&e, "date-value");
                    let time_value = attr_value(&e, "time-value");
                    if let Some(formatted) = format_ods_cell(
                        value_type.as_deref(),
                        raw_value.as_deref(),
                        bool_value.as_deref(),
                        date_value.as_deref(),
                        time_value.as_deref(),
                        "",
                    ) {
                        acc.push_repeated_formatted(
                            row_start, row_repeat, col_idx, col_repeat, &formatted,
                        );
                    }
                    col_idx = col_idx.saturating_add(col_repeat);
                }
            }
            Ok(Event::End(e)) if e.local_name().as_ref() == "table-row" => break,
            Ok(Event::Eof) => return Ok(Some(SpreadsheetInvalidReason::Corrupted)),
            Err(_) => {
                interrupted(cancel)?;
                if reader.get_ref().get_ref().exceeded {
                    return Ok(Some(SpreadsheetInvalidReason::UnsafeArchive));
                }
                return Ok(Some(SpreadsheetInvalidReason::Corrupted));
            }
            Ok(_) => {}
        }
    }
    Ok(None)
}

fn read_ods_cell_text<R: Read>(
    reader: &mut XmlReader<BufReader<BoundedZipReader<'_, R>>>,
    cell_local_name: &str,
    cancel: &AtomicBool,
) -> io::Result<(String, Option<SpreadsheetInvalidReason>)> {
    let mut text = String::new();
    let mut depth: usize = 1;
    let mut annotation_depth: usize = 0;
    let mut in_paragraph = false;
    let mut para_count: usize = 0;
    let mut buf = Vec::with_capacity(512);

    while depth > 0 {
        interrupted(cancel)?;
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let local = e.local_name();
                if local.as_ref() == cell_local_name {
                    depth += 1;
                } else if local.as_ref() == "annotation" {
                    annotation_depth += 1;
                } else if depth == 1 && annotation_depth == 0 && local.as_ref() == "p" {
                    if para_count > 0 && text.len() < MAX_ODS_CELL_TEXT_ACCUM_BYTES {
                        text.push(' ');
                    }
                    para_count += 1;
                    in_paragraph = true;
                }
            }
            Ok(Event::Empty(e)) => {
                if in_paragraph && text.len() < MAX_ODS_CELL_TEXT_ACCUM_BYTES {
                    let local = e.local_name();
                    if local.as_ref() == "s" {
                        let spaces = parse_repeat_attr(&e, "c").min(64);
                        for _ in 0..spaces {
                            if text.len() >= MAX_ODS_CELL_TEXT_ACCUM_BYTES {
                                break;
                            }
                            text.push(' ');
                        }
                    } else if matches!(local.as_ref(), "tab" | "line-break") {
                        text.push(' ');
                    }
                }
            }
            Ok(Event::Text(e)) => {
                if in_paragraph && text.len() < MAX_ODS_CELL_TEXT_ACCUM_BYTES {
                    let decoded = e.xml10_content();
                    append_bounded_str(&mut text, &decoded);
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if in_paragraph && text.len() < MAX_ODS_CELL_TEXT_ACCUM_BYTES {
                    if let Ok(Some(ch)) = e.resolve_char_ref() {
                        if text.len() + ch.len_utf8() <= MAX_ODS_CELL_TEXT_ACCUM_BYTES {
                            text.push(ch);
                        }
                    } else if let Some(resolved) = quick_xml::escape::resolve_xml_entity(e.as_ref())
                    {
                        append_bounded_str(&mut text, resolved);
                    }
                }
            }
            Ok(Event::CData(e)) => {
                if in_paragraph && text.len() < MAX_ODS_CELL_TEXT_ACCUM_BYTES {
                    let decoded = e.xml10_content();
                    append_bounded_str(&mut text, &decoded);
                }
            }
            Ok(Event::End(e)) => {
                let local = e.local_name();
                if local.as_ref() == cell_local_name {
                    depth -= 1;
                } else if local.as_ref() == "annotation" {
                    annotation_depth = annotation_depth.saturating_sub(1);
                } else if depth == 1 && annotation_depth == 0 && local.as_ref() == "p" {
                    in_paragraph = false;
                }
            }
            Ok(Event::Eof) => return Ok((text, Some(SpreadsheetInvalidReason::Corrupted))),
            Err(_) => {
                interrupted(cancel)?;
                if reader.get_ref().get_ref().exceeded {
                    return Ok((text, Some(SpreadsheetInvalidReason::UnsafeArchive)));
                }
                return Ok((text, Some(SpreadsheetInvalidReason::Corrupted)));
            }
            Ok(_) => {}
        }
    }
    Ok((text, None))
}

fn format_ods_cell(
    value_type: Option<&str>,
    raw_value: Option<&str>,
    bool_value: Option<&str>,
    date_value: Option<&str>,
    time_value: Option<&str>,
    text_content: &str,
) -> Option<String> {
    match value_type {
        Some("float" | "currency" | "percentage") => {
            if let Some(raw) = raw_value
                && let Ok(num) = raw.trim().parse::<f64>()
            {
                return Some(format_excel_float(num));
            }
            if !text_content.is_empty() {
                Some(text_content.to_owned())
            } else {
                None
            }
        }
        Some("boolean") => match bool_value.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("true" | "1") => Some("TRUE".to_owned()),
            Some("false" | "0") => Some("FALSE".to_owned()),
            _ if !text_content.is_empty() => Some(text_content.to_owned()),
            _ => None,
        },
        Some("date") => {
            if let Some(raw) = date_value {
                return Some(format_iso_datetime(raw));
            }
            if !text_content.is_empty() {
                Some(text_content.to_owned())
            } else {
                None
            }
        }
        Some("time") => {
            if let Some(raw) = time_value {
                return Some(format_ods_duration(raw));
            }
            if !text_content.is_empty() {
                Some(text_content.to_owned())
            } else {
                None
            }
        }
        Some("string") | None => {
            if !text_content.is_empty() {
                Some(text_content.to_owned())
            } else {
                None
            }
        }
        Some(_) => {
            if !text_content.is_empty() {
                Some(text_content.to_owned())
            } else {
                raw_value.map(str::to_owned)
            }
        }
    }
}

fn format_ods_duration(raw: &str) -> String {
    // Common ODS ISO-8601 duration format: PT09H30M00S
    let trimmed = raw.trim();
    if let Some(body) = trimmed.strip_prefix("PT") {
        let mut hours: u64 = 0;
        let mut mins: u64 = 0;
        let mut secs: f64 = 0.0;
        let mut num_start: Option<usize> = None;
        let mut parsed_any = false;
        for (i, ch) in body.char_indices() {
            if ch.is_ascii_digit() || ch == '.' {
                if num_start.is_none() {
                    num_start = Some(i);
                }
            } else if let Some(start) = num_start.take() {
                let slice = &body[start..i];
                match ch {
                    'H' => {
                        if let Ok(v) = slice.parse::<u64>() {
                            hours = v;
                            parsed_any = true;
                        }
                    }
                    'M' => {
                        if let Ok(v) = slice.parse::<u64>() {
                            mins = v;
                            parsed_any = true;
                        }
                    }
                    'S' => {
                        if let Ok(v) = slice.parse::<f64>() {
                            secs = v;
                            parsed_any = true;
                        }
                    }
                    _ => return trimmed.to_owned(),
                }
            }
        }
        if parsed_any {
            let whole_secs = secs.trunc() as u64;
            let millis = ((secs - secs.trunc()) * 1000.0).round() as u64;
            if millis == 0 {
                return format!("{hours:02}:{mins:02}:{whole_secs:02}");
            }
            return format!("{hours:02}:{mins:02}:{whole_secs:02}.{millis:03}");
        }
    }
    trimmed.to_owned()
}

fn append_bounded_str(out: &mut String, piece: &str) {
    let remaining = MAX_ODS_CELL_TEXT_ACCUM_BYTES.saturating_sub(out.len());
    if piece.len() <= remaining {
        out.push_str(piece);
    } else {
        for ch in piece.chars() {
            if out.len() + ch.len_utf8() > MAX_ODS_CELL_TEXT_ACCUM_BYTES {
                break;
            }
            out.push(ch);
        }
    }
}

fn attr_value(elem: &BytesStart<'_>, local_name: &str) -> Option<String> {
    for attr in elem.attributes().flatten() {
        if attr.key.local_name().as_ref() == local_name
            && let Ok(val) = attr.normalized_value(quick_xml::XmlVersion::default())
        {
            return Some(val.into_owned());
        }
    }
    None
}

fn parse_repeat_attr(elem: &BytesStart<'_>, local_name: &str) -> u32 {
    attr_value(elem, local_name)
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map(|n| n.clamp(1, u32::MAX as u64) as u32)
        .unwrap_or(1)
}
