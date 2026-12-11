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

//! Pure-Rust, security-hardened OOXML (`.docx`) to Markdown preview extractor.
//!
//! Enforces a strict internal path whitelist, bounded XML decompression via `Read::take`,
//! XXE-safe XML parsing (no DTD entity expansion), safe URL scheme filtering, and
//! bounded UTF-8 Markdown output with graceful truncation.

use quick_xml::{
    Reader, XmlVersion,
    events::{BytesRef, BytesStart, Event},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    io::{self, BufReader, Read, Seek, SeekFrom},
    sync::atomic::{AtomicBool, Ordering},
};
use zip::{ZipArchive, result::ZipError};

/// Maximum uncompressed bytes permitted for a single whitelisted OOXML XML part (16 MiB).
pub const MAX_DOCX_XML_BYTES: u64 = 16 * 1024 * 1024;
/// Maximum Markdown output bytes returned for Stage preview (512 KiB).
pub const MAX_DOCX_OUTPUT_BYTES: usize = 512 * 1024;

const MAX_DOCX_RELS: usize = 16_384;
const MAX_DOCX_STYLES: usize = 4_096;
const MAX_DOCX_NUMBERING: usize = 4_096;
const MAX_DOCX_TABLE_COLS: usize = 64;
const MAX_DOCX_STYLE_DEPTH: usize = 16;
const INITIAL_XML_BUFFER_CAP: usize = 64 * 1024;
const OLE2_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

const WHITELIST_DOCUMENT: &str = "word/document.xml";
const WHITELIST_RELS: &str = "word/_rels/document.xml.rels";
const WHITELIST_STYLES: &str = "word/styles.xml";
const WHITELIST_NUMBERING: &str = "word/numbering.xml";
const WHITELIST_CORE: &str = "docProps/core.xml";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentDocxInvalidReason")]
pub enum DocxInvalidReason {
    CorruptArchive,
    MissingDocument,
    MalformedXml,
    XmlTooLarge,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedDocx {
    pub markdown: String,
    pub title: Option<String>,
    pub author: Option<String>,
    pub paragraph_count: u64,
    pub word_count: u64,
    pub truncated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocxParseError {
    Encrypted,
    Invalid(DocxInvalidReason),
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DocxParseLimits {
    pub max_xml_bytes: u64,
    pub max_output_bytes: usize,
}

impl Default for DocxParseLimits {
    fn default() -> Self {
        Self {
            max_xml_bytes: MAX_DOCX_XML_BYTES,
            max_output_bytes: MAX_DOCX_OUTPUT_BYTES,
        }
    }
}

/// Extract structured Markdown and metadata from an OOXML `.docx` stream using default limits.
pub fn parse_docx<R: Read + Seek>(
    reader: R,
    cancel: &AtomicBool,
) -> Result<ParsedDocx, DocxParseError> {
    parse_docx_with_limits(reader, DocxParseLimits::default(), cancel)
}

/// Extract structured Markdown and metadata from an OOXML `.docx` stream with explicit limits.
pub fn parse_docx_with_limits<R: Read + Seek>(
    mut reader: R,
    limits: DocxParseLimits,
    cancel: &AtomicBool,
) -> Result<ParsedDocx, DocxParseError> {
    check_cancel(cancel)?;

    let mut magic = [0_u8; 8];
    let magic_len = read_up_to(&mut reader, &mut magic)
        .map_err(|_| DocxParseError::Invalid(DocxInvalidReason::CorruptArchive))?;
    if magic_len == OLE2_MAGIC.len() && magic == OLE2_MAGIC {
        return Err(DocxParseError::Encrypted);
    }
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|_| DocxParseError::Invalid(DocxInvalidReason::CorruptArchive))?;

    let mut archive = ZipArchive::new(reader).map_err(classify_zip_error)?;
    let entries = locate_whitelisted_entries(&archive, cancel)?;
    let document_index = entries
        .document
        .ok_or(DocxParseError::Invalid(DocxInvalidReason::MissingDocument))?;

    let rels = match entries.rels {
        Some(idx) => {
            let bytes = read_xml_entry_bounded(&mut archive, idx, limits.max_xml_bytes, cancel)?;
            parse_rels(&bytes, cancel)?
        }
        None => HashMap::new(),
    };
    let styles = match entries.styles {
        Some(idx) => {
            let bytes = read_xml_entry_bounded(&mut archive, idx, limits.max_xml_bytes, cancel)?;
            parse_styles(&bytes, cancel)?
        }
        None => StylesTable::default(),
    };
    let numbering = match entries.numbering {
        Some(idx) => {
            let bytes = read_xml_entry_bounded(&mut archive, idx, limits.max_xml_bytes, cancel)?;
            parse_numbering(&bytes, cancel)?
        }
        None => NumberingTable::default(),
    };
    let core = match entries.core {
        Some(idx) => {
            let bytes = read_xml_entry_bounded(&mut archive, idx, limits.max_xml_bytes, cancel)?;
            parse_core_props(&bytes, cancel)?
        }
        None => CoreProps::default(),
    };

    check_cancel(cancel)?;
    let doc_entry = archive
        .by_index(document_index)
        .map_err(classify_zip_error)?;
    let limited = BoundedCancelReader::new(doc_entry, limits.max_xml_bytes, cancel);
    let mut parser = DocumentParser::new(rels, styles, numbering, limits.max_output_bytes);
    parser.parse_stream(limited, cancel)?;

    let paragraph_count = parser.paragraph_count;
    let word_count = parser.word_count;
    let truncated = parser.output.truncated;
    let markdown = parser.finish_markdown();
    Ok(ParsedDocx {
        markdown,
        title: core.title,
        author: core.author,
        paragraph_count,
        word_count,
        truncated,
    })
}

#[derive(Default)]
struct WhitelistedEntries {
    document: Option<usize>,
    rels: Option<usize>,
    styles: Option<usize>,
    numbering: Option<usize>,
    core: Option<usize>,
}

fn locate_whitelisted_entries<R: Read + Seek>(
    archive: &ZipArchive<R>,
    cancel: &AtomicBool,
) -> Result<WhitelistedEntries, DocxParseError> {
    let mut found = WhitelistedEntries::default();
    for idx in 0..archive.len() {
        if idx % 256 == 0 {
            check_cancel(cancel)?;
        }
        let Some(Ok(name)) = archive.name_for_index(idx) else {
            continue;
        };
        let name = name.as_ref();
        if !is_safe_zip_entry_name(name) {
            continue;
        }
        if name.eq_ignore_ascii_case("EncryptedPackage")
            || name.eq_ignore_ascii_case("EncryptionInfo")
        {
            return Err(DocxParseError::Encrypted);
        }
        if name == WHITELIST_DOCUMENT
            || (found.document.is_none() && name.eq_ignore_ascii_case(WHITELIST_DOCUMENT))
        {
            found.document = Some(idx);
        } else if name == WHITELIST_RELS
            || (found.rels.is_none() && name.eq_ignore_ascii_case(WHITELIST_RELS))
        {
            found.rels = Some(idx);
        } else if name == WHITELIST_STYLES
            || (found.styles.is_none() && name.eq_ignore_ascii_case(WHITELIST_STYLES))
        {
            found.styles = Some(idx);
        } else if name == WHITELIST_NUMBERING
            || (found.numbering.is_none() && name.eq_ignore_ascii_case(WHITELIST_NUMBERING))
        {
            found.numbering = Some(idx);
        } else if name == WHITELIST_CORE
            || (found.core.is_none() && name.eq_ignore_ascii_case(WHITELIST_CORE))
        {
            found.core = Some(idx);
        }
    }
    Ok(found)
}

fn is_safe_zip_entry_name(name: &str) -> bool {
    if name.is_empty()
        || name.starts_with('/')
        || name.starts_with('\\')
        || name.contains('\\')
        || name.contains('\0')
    {
        return false;
    }
    for segment in name.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return false;
        }
    }
    true
}

fn read_xml_entry_bounded<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    index: usize,
    max_xml_bytes: u64,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, DocxParseError> {
    check_cancel(cancel)?;
    let entry = archive.by_index(index).map_err(classify_zip_error)?;
    let cap = usize::try_from(entry.size().min(INITIAL_XML_BUFFER_CAP as u64)).unwrap_or(0);
    let mut out = Vec::with_capacity(cap);
    let mut limited = entry.take(max_xml_bytes.saturating_add(1));
    let mut chunk = [0_u8; 8192];
    loop {
        check_cancel(cancel)?;
        let n = match limited.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(DocxParseError::Invalid(DocxInvalidReason::CorruptArchive)),
        };
        out.extend_from_slice(&chunk[..n]);
        if out.len() as u64 > max_xml_bytes {
            return Err(DocxParseError::Invalid(DocxInvalidReason::XmlTooLarge));
        }
    }
    Ok(out)
}

struct BoundedCancelReader<'a, R: Read> {
    inner: io::Take<R>,
    max_bytes: u64,
    bytes_read: u64,
    exceeded: bool,
    cancelled: bool,
    cancel: &'a AtomicBool,
}

impl<'a, R: Read> BoundedCancelReader<'a, R> {
    fn new(inner: R, max_bytes: u64, cancel: &'a AtomicBool) -> Self {
        Self {
            inner: inner.take(max_bytes.saturating_add(1)),
            max_bytes,
            bytes_read: 0,
            exceeded: false,
            cancelled: false,
            cancel,
        }
    }
}

impl<R: Read> Read for BoundedCancelReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            self.cancelled = true;
            return Err(io::Error::new(io::ErrorKind::Interrupted, "docx_cancelled"));
        }
        let n = self.inner.read(buf)?;
        self.bytes_read = self.bytes_read.saturating_add(n as u64);
        if self.bytes_read > self.max_bytes {
            self.exceeded = true;
            return Err(io::Error::other("docx_xml_too_large"));
        }
        Ok(n)
    }
}

fn classify_zip_error(err: ZipError) -> DocxParseError {
    match err {
        ZipError::UnsupportedArchive(msg)
            if msg.to_ascii_lowercase().contains("password")
                || msg.to_ascii_lowercase().contains("encrypt") =>
        {
            DocxParseError::Encrypted
        }
        _ => DocxParseError::Invalid(DocxInvalidReason::CorruptArchive),
    }
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), DocxParseError> {
    if cancel.load(Ordering::Relaxed) {
        Err(DocxParseError::Cancelled)
    } else {
        Ok(())
    }
}

fn read_up_to<R: Read>(reader: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut total = 0;
    while total < buf.len() {
        match reader.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(total)
}

fn attr_local(e: &BytesStart<'_>, local: &str) -> Option<String> {
    for attr in e.attributes().flatten() {
        if attr.key.local_name().as_ref() == local
            && let Ok(val) = attr.normalized_value(XmlVersion::Implicit1_0)
        {
            return Some(val.into_owned());
        }
    }
    None
}

fn attr_bool_toggle(e: &BytesStart<'_>) -> bool {
    match attr_local(e, "val") {
        None => true,
        Some(v) => !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "none"
        ),
    }
}

fn decode_general_ref(r: &BytesRef<'_>) -> Option<String> {
    if let Ok(Some(ch)) = r.resolve_char_ref() {
        return Some(ch.to_string());
    }
    if let Some(resolved) = quick_xml::escape::resolve_xml_entity(r.as_ref()) {
        return Some(resolved.to_owned());
    }
    None
}

/// Only allow safe external URL schemes (`http:`, `https:`, `mailto:`).
pub fn sanitize_external_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.bytes().any(|b| b <= 0x1F || b == 0x7F) {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let allowed = if let Some(rest) = lower.strip_prefix("http://") {
        !rest.is_empty()
    } else if let Some(rest) = lower.strip_prefix("https://") {
        !rest.is_empty()
    } else if let Some(rest) = lower.strip_prefix("mailto:") {
        !rest.is_empty()
    } else {
        false
    };
    if !allowed {
        return None;
    }
    let mut sanitized = String::with_capacity(trimmed.len());
    for ch in trimmed.chars() {
        match ch {
            ' ' => sanitized.push_str("%20"),
            '(' => sanitized.push_str("%28"),
            ')' => sanitized.push_str("%29"),
            '<' => sanitized.push_str("%3C"),
            '>' => sanitized.push_str("%3E"),
            _ => sanitized.push(ch),
        }
    }
    Some(sanitized)
}

fn parse_rels(
    bytes: &[u8],
    cancel: &AtomicBool,
) -> Result<HashMap<String, String>, DocxParseError> {
    let mut reader = Reader::from_reader(bytes);
    let mut buf = Vec::new();
    let mut rels = HashMap::new();
    let mut events = 0_usize;
    loop {
        events += 1;
        if events.is_multiple_of(512) {
            check_cancel(cancel)?;
        }
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e) | Event::Empty(ref e))
                if e.local_name().as_ref() == "Relationship" =>
            {
                if rels.len() >= MAX_DOCX_RELS {
                    continue;
                }
                let id = attr_local(e, "Id");
                let target = attr_local(e, "Target");
                let target_mode = attr_local(e, "TargetMode");
                let is_external = target_mode
                    .as_deref()
                    .is_none_or(|m| m.eq_ignore_ascii_case("External"));
                if is_external
                    && let (Some(id), Some(target)) = (id, target)
                    && let Some(safe) = sanitize_external_url(&target)
                {
                    rels.insert(id, safe);
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(_) => return Err(DocxParseError::Invalid(DocxInvalidReason::MalformedXml)),
        }
    }
    Ok(rels)
}

#[derive(Default, Clone)]
struct CoreProps {
    title: Option<String>,
    author: Option<String>,
}

fn parse_core_props(bytes: &[u8], cancel: &AtomicBool) -> Result<CoreProps, DocxParseError> {
    let mut reader = Reader::from_reader(bytes);
    let mut buf = Vec::new();
    let mut props = CoreProps::default();
    let mut field: Option<&'static str> = None;
    let mut acc = String::new();
    loop {
        check_cancel(cancel)?;
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                acc.clear();
                field = match e.local_name().as_ref() {
                    "title" => Some("title"),
                    "creator" => Some("creator"),
                    _ => None,
                };
            }
            Ok(Event::Text(ref t)) if field.is_some() => {
                acc.push_str(&t.xml10_content());
            }
            Ok(Event::CData(ref c)) if field.is_some() => {
                acc.push_str(c.as_ref());
            }
            Ok(Event::GeneralRef(ref r)) if field.is_some() => {
                if let Some(s) = decode_general_ref(r) {
                    acc.push_str(&s);
                }
            }
            Ok(Event::End(_)) => {
                if let Some(kind) = field.take() {
                    let trimmed = acc.trim();
                    if !trimmed.is_empty() {
                        let cleaned = trimmed.chars().take(512).collect::<String>();
                        match kind {
                            "title" if props.title.is_none() => props.title = Some(cleaned),
                            "creator" if props.author.is_none() => props.author = Some(cleaned),
                            _ => {}
                        }
                    }
                    acc.clear();
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(_) => return Err(DocxParseError::Invalid(DocxInvalidReason::MalformedXml)),
        }
    }
    Ok(props)
}

#[derive(Default, Clone, Debug)]
struct StyleDef {
    name: Option<String>,
    based_on: Option<String>,
    outline_lvl: Option<u8>,
    num_id: Option<String>,
    ilvl: Option<u8>,
    is_quote: bool,
    bold: Option<bool>,
    italic: Option<bool>,
    strike: Option<bool>,
    monospace: bool,
}

#[derive(Default)]
struct StylesTable {
    paragraph: HashMap<String, StyleDef>,
    character: HashMap<String, StyleDef>,
}

impl StylesTable {
    fn resolve_heading_level(&self, style_id: &str) -> Option<u8> {
        if let Some(lvl) = heading_level_from_label(style_id) {
            return Some(lvl);
        }
        let mut current = Some(style_id);
        let mut seen = HashSet::new();
        for _ in 0..MAX_DOCX_STYLE_DEPTH {
            let id = current?;
            if !seen.insert(id) {
                break;
            }
            let def = self.paragraph.get(id)?;
            if let Some(lvl) = def.outline_lvl
                && lvl <= 5
            {
                return Some(lvl + 1);
            }
            if let Some(ref name) = def.name
                && let Some(lvl) = heading_level_from_label(name)
            {
                return Some(lvl);
            }
            current = def.based_on.as_deref();
        }
        None
    }

    fn resolve_paragraph_quote(&self, style_id: &str) -> bool {
        if is_quote_label(style_id) {
            return true;
        }
        let mut current = Some(style_id);
        let mut seen = HashSet::new();
        for _ in 0..MAX_DOCX_STYLE_DEPTH {
            let Some(id) = current else { break };
            if !seen.insert(id) {
                break;
            }
            let Some(def) = self.paragraph.get(id) else {
                break;
            };
            if def.is_quote {
                return true;
            }
            current = def.based_on.as_deref();
        }
        false
    }

    fn resolve_paragraph_num(&self, style_id: &str) -> (Option<String>, Option<u8>) {
        let mut num_id = None;
        let mut ilvl = None;
        let mut current = Some(style_id);
        let mut seen = HashSet::new();
        for _ in 0..MAX_DOCX_STYLE_DEPTH {
            let Some(id) = current else { break };
            if !seen.insert(id) {
                break;
            }
            let Some(def) = self.paragraph.get(id) else {
                break;
            };
            if num_id.is_none() {
                num_id = def.num_id.clone();
            }
            if ilvl.is_none() {
                ilvl = def.ilvl;
            }
            if num_id.is_some() && ilvl.is_some() {
                break;
            }
            current = def.based_on.as_deref();
        }
        (num_id, ilvl)
    }

    fn resolve_paragraph_code(&self, style_id: &str) -> bool {
        if is_code_label(style_id) {
            return true;
        }
        let mut current = Some(style_id);
        let mut seen = HashSet::new();
        for _ in 0..MAX_DOCX_STYLE_DEPTH {
            let Some(id) = current else { break };
            if !seen.insert(id) {
                break;
            }
            let Some(def) = self.paragraph.get(id) else {
                break;
            };
            if def.monospace || def.name.as_deref().is_some_and(is_code_label) {
                return true;
            }
            current = def.based_on.as_deref();
        }
        false
    }

    fn resolve_char_style(&self, style_id: &str) -> RunStylePatch {
        let mut patch = RunStylePatch::default();
        if is_code_label(style_id) {
            patch.code = true;
        }
        let mut current = Some(style_id);
        let mut seen = HashSet::new();
        for _ in 0..MAX_DOCX_STYLE_DEPTH {
            let Some(id) = current else { break };
            if !seen.insert(id) {
                break;
            }
            let Some(def) = self.character.get(id) else {
                break;
            };
            if patch.bold.is_none() {
                patch.bold = def.bold;
            }
            if patch.italic.is_none() {
                patch.italic = def.italic;
            }
            if patch.strike.is_none() {
                patch.strike = def.strike;
            }
            if def.monospace || def.name.as_deref().is_some_and(is_code_label) {
                patch.code = true;
            }
            current = def.based_on.as_deref();
        }
        patch
    }
}

#[derive(Default, Clone, Copy)]
struct RunStylePatch {
    bold: Option<bool>,
    italic: Option<bool>,
    strike: Option<bool>,
    code: bool,
}

fn heading_level_from_label(label: &str) -> Option<u8> {
    let trimmed = label.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower == "title" || trimmed == "文档标题" {
        return Some(1);
    }
    if lower == "subtitle" || trimmed == "副标题" {
        return Some(2);
    }
    if let Some(rest) = lower.strip_prefix("heading") {
        let digit = rest.trim_start_matches([' ', '-', '_']);
        if let Ok(n) = digit.parse::<u8>()
            && (1..=6).contains(&n)
        {
            return Some(n);
        }
    }
    for prefix in ["标题", "標題", "見出し", "제목"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let digit = rest.trim();
            if let Ok(n) = digit.parse::<u8>()
                && (1..=6).contains(&n)
            {
                return Some(n);
            }
        }
    }
    None
}

fn is_quote_label(label: &str) -> bool {
    let lower = label.to_ascii_lowercase();
    lower.contains("quote") || label.contains("引用")
}

fn is_code_label(label: &str) -> bool {
    let lower = label.to_ascii_lowercase();
    lower == "code"
        || lower == "inlinecode"
        || lower == "inline code"
        || lower == "verbatim char"
        || lower == "source code"
        || lower == "html code"
        || lower == "monospace"
        || lower.ends_with("code")
        || lower.contains("code char")
}

fn is_monospace_font(font: &str) -> bool {
    let lower = font.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    lower.contains("mono")
        || lower.contains("courier")
        || lower.contains("consolas")
        || lower.contains("menlo")
        || lower.contains("monaco")
        || lower.contains("fira code")
        || lower.contains("jetbrains")
        || lower.contains("source code")
        || lower.contains("inconsolata")
        || lower.contains("cascadia")
        || lower == "fixedsys"
}

fn parse_styles(bytes: &[u8], cancel: &AtomicBool) -> Result<StylesTable, DocxParseError> {
    let mut reader = Reader::from_reader(bytes);
    let mut buf = Vec::new();
    let mut table = StylesTable::default();
    let mut in_style = false;
    let mut style_type = String::new();
    let mut style_id = String::new();
    let mut current = StyleDef::default();
    let mut in_ppr = false;
    let mut in_numpr = false;
    let mut in_rpr = false;
    let mut events = 0_usize;

    loop {
        events += 1;
        if events.is_multiple_of(512) {
            check_cancel(cancel)?;
        }
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => match e.local_name().as_ref() {
                "style" => {
                    in_style = true;
                    style_type = attr_local(e, "type").unwrap_or_default();
                    style_id = attr_local(e, "styleId").unwrap_or_default();
                    current = StyleDef::default();
                }
                "pPr" if in_style => in_ppr = true,
                "numPr" if in_ppr => in_numpr = true,
                "rPr" if in_style => in_rpr = true,
                _ if in_style => {
                    apply_style_element(e, &mut current, in_ppr, in_numpr, in_rpr);
                }
                _ => {}
            },
            Ok(Event::Empty(ref e)) if in_style => {
                apply_style_element(e, &mut current, in_ppr, in_numpr, in_rpr);
            }
            Ok(Event::End(ref e)) => match e.local_name().as_ref() {
                "style" if in_style => {
                    in_style = false;
                    in_ppr = false;
                    in_numpr = false;
                    in_rpr = false;
                    if !style_id.is_empty() {
                        if style_type.eq_ignore_ascii_case("paragraph")
                            && table.paragraph.len() < MAX_DOCX_STYLES
                        {
                            table.paragraph.insert(style_id.clone(), current.clone());
                        } else if style_type.eq_ignore_ascii_case("character")
                            && table.character.len() < MAX_DOCX_STYLES
                        {
                            table.character.insert(style_id.clone(), current.clone());
                        }
                    }
                }
                "pPr" => {
                    in_ppr = false;
                    in_numpr = false;
                }
                "numPr" => in_numpr = false,
                "rPr" => in_rpr = false,
                _ => {}
            },
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(_) => return Err(DocxParseError::Invalid(DocxInvalidReason::MalformedXml)),
        }
    }
    Ok(table)
}

fn apply_style_element(
    e: &BytesStart<'_>,
    current: &mut StyleDef,
    in_ppr: bool,
    in_numpr: bool,
    in_rpr: bool,
) {
    match e.local_name().as_ref() {
        "name" => {
            if let Some(name) = attr_local(e, "val") {
                if is_quote_label(&name) {
                    current.is_quote = true;
                }
                current.name = Some(name);
            }
        }
        "basedOn" => {
            current.based_on = attr_local(e, "val");
        }
        "outlineLvl" if in_ppr => {
            if let Some(val) = attr_local(e, "val")
                && let Ok(lvl) = val.parse::<u8>()
            {
                current.outline_lvl = Some(lvl);
            }
        }
        "numId" if in_numpr => {
            current.num_id = attr_local(e, "val");
        }
        "ilvl" if in_numpr => {
            if let Some(val) = attr_local(e, "val")
                && let Ok(lvl) = val.parse::<u8>()
            {
                current.ilvl = Some(lvl);
            }
        }
        "b" if in_rpr => current.bold = Some(attr_bool_toggle(e)),
        "i" if in_rpr => current.italic = Some(attr_bool_toggle(e)),
        "strike" | "dstrike" if in_rpr => current.strike = Some(attr_bool_toggle(e)),
        "rFonts" if in_rpr => {
            for attr_name in ["ascii", "hAnsi", "cs"] {
                if let Some(font) = attr_local(e, attr_name)
                    && is_monospace_font(&font)
                {
                    current.monospace = true;
                    break;
                }
            }
        }
        _ => {}
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ListKind {
    Bullet,
    Ordered,
}

#[derive(Clone, Copy, Debug)]
struct LevelDef {
    kind: ListKind,
    start: u64,
}

#[derive(Default)]
struct NumberingTable {
    abstract_levels: HashMap<(String, u8), LevelDef>,
    num_to_abstract: HashMap<String, String>,
    start_overrides: HashMap<(String, u8), u64>,
}

impl NumberingTable {
    fn resolve(&self, num_id: &str, ilvl: u8) -> LevelDef {
        let base = self
            .num_to_abstract
            .get(num_id)
            .and_then(|abs| self.abstract_levels.get(&(abs.clone(), ilvl)).copied())
            .unwrap_or(LevelDef {
                kind: ListKind::Bullet,
                start: 1,
            });
        let start = self
            .start_overrides
            .get(&(num_id.to_owned(), ilvl))
            .copied()
            .unwrap_or(base.start);
        LevelDef {
            kind: base.kind,
            start,
        }
    }
}

fn parse_numbering(bytes: &[u8], cancel: &AtomicBool) -> Result<NumberingTable, DocxParseError> {
    let mut reader = Reader::from_reader(bytes);
    let mut buf = Vec::new();
    let mut table = NumberingTable::default();
    let mut cur_abstract: Option<String> = None;
    let mut cur_ilvl: Option<u8> = None;
    let mut cur_lvl_def = LevelDef {
        kind: ListKind::Bullet,
        start: 1,
    };
    let mut cur_num: Option<String> = None;
    let mut cur_override_ilvl: Option<u8> = None;
    let mut events = 0_usize;

    loop {
        events += 1;
        if events.is_multiple_of(512) {
            check_cancel(cancel)?;
        }
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => match e.local_name().as_ref() {
                "abstractNum" => cur_abstract = attr_local(e, "abstractNumId"),
                "lvl" if cur_abstract.is_some() => {
                    cur_ilvl = attr_local(e, "ilvl").and_then(|v| v.parse::<u8>().ok());
                    cur_lvl_def = LevelDef {
                        kind: ListKind::Bullet,
                        start: 1,
                    };
                }
                "num" => cur_num = attr_local(e, "numId"),
                "lvlOverride" if cur_num.is_some() => {
                    cur_override_ilvl = attr_local(e, "ilvl").and_then(|v| v.parse::<u8>().ok());
                }
                _ => apply_numbering_element(
                    e,
                    &mut table,
                    cur_abstract.as_deref(),
                    cur_ilvl,
                    &mut cur_lvl_def,
                    cur_num.as_deref(),
                    cur_override_ilvl,
                ),
            },
            Ok(Event::Empty(ref e)) => apply_numbering_element(
                e,
                &mut table,
                cur_abstract.as_deref(),
                cur_ilvl,
                &mut cur_lvl_def,
                cur_num.as_deref(),
                cur_override_ilvl,
            ),
            Ok(Event::End(ref e)) => match e.local_name().as_ref() {
                "abstractNum" => {
                    cur_abstract = None;
                    cur_ilvl = None;
                }
                "lvl" => {
                    if let (Some(abs), Some(ilvl)) = (cur_abstract.as_ref(), cur_ilvl.take())
                        && table.abstract_levels.len() < MAX_DOCX_NUMBERING
                    {
                        table
                            .abstract_levels
                            .insert((abs.clone(), ilvl), cur_lvl_def);
                    }
                }
                "num" => {
                    cur_num = None;
                    cur_override_ilvl = None;
                }
                "lvlOverride" => cur_override_ilvl = None,
                _ => {}
            },
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(_) => return Err(DocxParseError::Invalid(DocxInvalidReason::MalformedXml)),
        }
    }
    Ok(table)
}

fn apply_numbering_element(
    e: &BytesStart<'_>,
    table: &mut NumberingTable,
    cur_abstract: Option<&str>,
    cur_ilvl: Option<u8>,
    cur_lvl_def: &mut LevelDef,
    cur_num: Option<&str>,
    cur_override_ilvl: Option<u8>,
) {
    match e.local_name().as_ref() {
        "numFmt" if cur_abstract.is_some() && cur_ilvl.is_some() => {
            if let Some(val) = attr_local(e, "val") {
                let lower = val.to_ascii_lowercase();
                cur_lvl_def.kind = if lower == "bullet" || lower == "none" {
                    ListKind::Bullet
                } else {
                    ListKind::Ordered
                };
            }
        }
        "start" if cur_abstract.is_some() && cur_ilvl.is_some() => {
            if let Some(val) = attr_local(e, "val")
                && let Ok(n) = val.parse::<u64>()
            {
                cur_lvl_def.start = n.max(1);
            }
        }
        "abstractNumId" if cur_num.is_some() => {
            if let (Some(num), Some(abs)) = (cur_num, attr_local(e, "val"))
                && table.num_to_abstract.len() < MAX_DOCX_NUMBERING
            {
                table.num_to_abstract.insert(num.to_owned(), abs);
            }
        }
        "startOverride" if cur_num.is_some() && cur_override_ilvl.is_some() => {
            if let (Some(num), Some(ilvl), Some(val)) =
                (cur_num, cur_override_ilvl, attr_local(e, "val"))
                && let Ok(n) = val.parse::<u64>()
                && table.start_overrides.len() < MAX_DOCX_NUMBERING
            {
                table
                    .start_overrides
                    .insert((num.to_owned(), ilvl), n.max(1));
            }
        }
        _ => {}
    }
}

#[derive(Default, Clone, PartialEq, Eq)]
struct RunFormat {
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
    vanish: bool,
    link_url: Option<String>,
}

struct StyledRun {
    text: String,
    format: RunFormat,
}

#[derive(Default)]
struct ParagraphState {
    style_id: Option<String>,
    outline_lvl: Option<u8>,
    num_id: Option<String>,
    ilvl: Option<u8>,
    has_bottom_border: bool,
    has_page_break: bool,
    runs: Vec<StyledRun>,
}

#[derive(Default)]
struct TableState {
    rows: Vec<Vec<String>>,
    current_row: Vec<String>,
    current_cell_parts: Vec<String>,
    current_grid_span: usize,
    in_row: bool,
    in_cell: bool,
    in_tcpr: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LastBlock {
    None,
    Normal,
    List,
    Rule,
}

struct MarkdownBuffer {
    buf: String,
    max_bytes: usize,
    truncated: bool,
}

impl MarkdownBuffer {
    fn new(max_bytes: usize) -> Self {
        Self {
            buf: String::new(),
            max_bytes,
            truncated: false,
        }
    }

    fn push_str(&mut self, s: &str) {
        if self.truncated || s.is_empty() {
            return;
        }
        let remaining = self.max_bytes.saturating_sub(self.buf.len());
        if s.len() <= remaining {
            self.buf.push_str(s);
            return;
        }
        let mut end = remaining;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        self.buf.push_str(&s[..end]);
        self.truncated = true;
    }

    fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }
}

#[derive(Default)]
struct FieldHyperlinkState {
    depth: usize,
    collecting_instr: bool,
    instr: String,
    active_url: Option<String>,
}

struct DocumentParser {
    rels: HashMap<String, String>,
    styles: StylesTable,
    numbering: NumberingTable,
    output: MarkdownBuffer,
    last_block: LastBlock,
    list_counters: HashMap<(String, u8), u64>,
    paragraph_count: u64,
    word_count: u64,

    skip_depth: usize,
    in_body: bool,
    table_depth: usize,
    table: TableState,

    in_paragraph: bool,
    in_ppr: bool,
    in_numpr: bool,
    in_pbdr: bool,
    paragraph: ParagraphState,

    in_run: bool,
    in_rpr: bool,
    in_text: bool,
    in_instr_text: bool,
    run_format: RunFormat,
    run_text: String,

    hyperlink_stack: Vec<Option<String>>,
    field_link: FieldHyperlinkState,
}

impl DocumentParser {
    fn new(
        rels: HashMap<String, String>,
        styles: StylesTable,
        numbering: NumberingTable,
        max_output_bytes: usize,
    ) -> Self {
        Self {
            rels,
            styles,
            numbering,
            output: MarkdownBuffer::new(max_output_bytes),
            last_block: LastBlock::None,
            list_counters: HashMap::new(),
            paragraph_count: 0,
            word_count: 0,
            skip_depth: 0,
            in_body: false,
            table_depth: 0,
            table: TableState::default(),
            in_paragraph: false,
            in_ppr: false,
            in_numpr: false,
            in_pbdr: false,
            paragraph: ParagraphState::default(),
            in_run: false,
            in_rpr: false,
            in_text: false,
            in_instr_text: false,
            run_format: RunFormat::default(),
            run_text: String::new(),
            hyperlink_stack: Vec::new(),
            field_link: FieldHyperlinkState::default(),
        }
    }

    fn parse_stream<R: Read>(
        &mut self,
        limited: BoundedCancelReader<'_, R>,
        cancel: &AtomicBool,
    ) -> Result<(), DocxParseError> {
        let mut reader = Reader::from_reader(BufReader::new(limited));
        let mut buf = Vec::new();
        let mut events = 0_usize;

        loop {
            if self.output.truncated {
                break;
            }
            events += 1;
            if events.is_multiple_of(512) {
                check_cancel(cancel)?;
            }
            buf.clear();
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(ref e)) => self.on_start(e),
                Ok(Event::Empty(ref e)) => self.on_empty(e),
                Ok(Event::End(ref e)) => self.on_end(e.local_name().as_ref()),
                Ok(Event::Text(ref t)) => {
                    if self.skip_depth == 0 {
                        let content = t.xml10_content();
                        self.on_text(&content);
                    }
                }
                Ok(Event::CData(ref c)) => {
                    if self.skip_depth == 0 {
                        self.on_text(c.as_ref());
                    }
                }
                Ok(Event::GeneralRef(ref r)) => {
                    if self.skip_depth == 0
                        && let Some(s) = decode_general_ref(r)
                    {
                        self.on_text(&s);
                    }
                }
                Ok(Event::Eof) => break,
                Ok(_) => {}
                Err(_) => {
                    let inner = reader.into_inner().into_inner();
                    if inner.cancelled {
                        return Err(DocxParseError::Cancelled);
                    }
                    if inner.exceeded {
                        return Err(DocxParseError::Invalid(DocxInvalidReason::XmlTooLarge));
                    }
                    return Err(DocxParseError::Invalid(DocxInvalidReason::MalformedXml));
                }
            }
        }

        let inner = reader.into_inner().into_inner();
        if inner.cancelled {
            return Err(DocxParseError::Cancelled);
        }
        if inner.exceeded {
            return Err(DocxParseError::Invalid(DocxInvalidReason::XmlTooLarge));
        }
        Ok(())
    }

    fn on_start(&mut self, e: &BytesStart<'_>) {
        let local = e.local_name();
        let name = local.as_ref();

        if self.skip_depth > 0 {
            self.skip_depth += 1;
            return;
        }
        if matches!(
            name,
            "del" | "Fallback" | "fldData" | "footnoteReference" | "endnoteReference"
        ) {
            self.skip_depth = 1;
            return;
        }

        if name == "body" {
            self.in_body = true;
            return;
        }
        if !self.in_body {
            return;
        }

        match name {
            "tbl" => {
                self.table_depth += 1;
                if self.table_depth == 1 {
                    self.table = TableState::default();
                }
            }
            "tr" if self.table_depth == 1 => {
                self.table.in_row = true;
                self.table.current_row.clear();
            }
            "tc" if self.table_depth == 1 && self.table.in_row => {
                self.table.in_cell = true;
                self.table.current_cell_parts.clear();
                self.table.current_grid_span = 1;
            }
            "tcPr" if self.table_depth == 1 && self.table.in_cell => {
                self.table.in_tcpr = true;
            }
            "gridSpan" if self.table_depth == 1 && self.table.in_tcpr => {
                if let Some(val) = attr_local(e, "val")
                    && let Ok(span) = val.parse::<usize>()
                {
                    self.table.current_grid_span = span.clamp(1, MAX_DOCX_TABLE_COLS);
                }
            }
            "p" => {
                self.in_paragraph = true;
                self.in_ppr = false;
                self.in_numpr = false;
                self.in_pbdr = false;
                self.paragraph = ParagraphState::default();
                self.hyperlink_stack.clear();
                self.field_link = FieldHyperlinkState::default();
            }
            "pPr" if self.in_paragraph => self.in_ppr = true,
            "numPr" if self.in_ppr => self.in_numpr = true,
            "pBdr" if self.in_ppr => self.in_pbdr = true,
            "hyperlink" if self.in_paragraph => {
                let url = attr_local(e, "id").and_then(|id| self.rels.get(&id).cloned());
                self.hyperlink_stack.push(url);
            }
            "fldSimple" if self.in_paragraph => {
                let url = attr_local(e, "instr").and_then(|instr| parse_hyperlink_instr(&instr));
                self.hyperlink_stack.push(url);
            }
            "r" if self.in_paragraph => {
                self.in_run = true;
                self.in_rpr = false;
                self.in_text = false;
                self.in_instr_text = false;
                self.run_format = RunFormat {
                    link_url: self.active_link_url(),
                    ..RunFormat::default()
                };
                self.run_text.clear();
            }
            "rPr" if self.in_run => self.in_rpr = true,
            "t" if self.in_run && !self.in_rpr => self.in_text = true,
            "instrText" if self.in_run && !self.in_rpr => self.in_instr_text = true,
            _ => self.handle_leaf_element(e),
        }
    }

    fn on_empty(&mut self, e: &BytesStart<'_>) {
        if self.skip_depth > 0 || !self.in_body {
            return;
        }
        self.handle_leaf_element(e);
    }

    fn handle_leaf_element(&mut self, e: &BytesStart<'_>) {
        let local = e.local_name();
        let name = local.as_ref();

        if self.table_depth == 1 && self.table.in_tcpr && name == "gridSpan" {
            if let Some(val) = attr_local(e, "val")
                && let Ok(span) = val.parse::<usize>()
            {
                self.table.current_grid_span = span.clamp(1, MAX_DOCX_TABLE_COLS);
            }
            return;
        }

        if self.in_ppr {
            match name {
                "pStyle" => self.paragraph.style_id = attr_local(e, "val"),
                "outlineLvl" => {
                    if let Some(val) = attr_local(e, "val")
                        && let Ok(lvl) = val.parse::<u8>()
                    {
                        self.paragraph.outline_lvl = Some(lvl);
                    }
                }
                "numId" if self.in_numpr => self.paragraph.num_id = attr_local(e, "val"),
                "ilvl" if self.in_numpr => {
                    if let Some(val) = attr_local(e, "val")
                        && let Ok(lvl) = val.parse::<u8>()
                    {
                        self.paragraph.ilvl = Some(lvl);
                    }
                }
                "bottom" if self.in_pbdr => {
                    let style = attr_local(e, "val").unwrap_or_default();
                    if !style.eq_ignore_ascii_case("none") && !style.eq_ignore_ascii_case("nil") {
                        self.paragraph.has_bottom_border = true;
                    }
                }
                _ => {}
            }
            return;
        }

        if self.in_rpr {
            match name {
                "b" => self.run_format.bold = attr_bool_toggle(e),
                "i" => self.run_format.italic = attr_bool_toggle(e),
                "strike" | "dstrike" => self.run_format.strike = attr_bool_toggle(e),
                "vanish" => self.run_format.vanish = attr_bool_toggle(e),
                "rStyle" => {
                    if let Some(style_id) = attr_local(e, "val") {
                        let patch = self.styles.resolve_char_style(&style_id);
                        if let Some(b) = patch.bold {
                            self.run_format.bold = b;
                        }
                        if let Some(i) = patch.italic {
                            self.run_format.italic = i;
                        }
                        if let Some(s) = patch.strike {
                            self.run_format.strike = s;
                        }
                        if patch.code {
                            self.run_format.code = true;
                        }
                    }
                }
                "rFonts" => {
                    for attr_name in ["ascii", "hAnsi", "cs"] {
                        if let Some(font) = attr_local(e, attr_name)
                            && is_monospace_font(&font)
                        {
                            self.run_format.code = true;
                            break;
                        }
                    }
                }
                _ => {}
            }
            return;
        }

        if self.in_run {
            match name {
                "br" | "cr" => {
                    if attr_local(e, "type")
                        .as_deref()
                        .is_some_and(|t| t.eq_ignore_ascii_case("page"))
                    {
                        self.paragraph.has_page_break = true;
                    } else {
                        self.run_text.push('\n');
                    }
                }
                "tab" => self.run_text.push('\t'),
                "noBreakHyphen" => self.run_text.push('-'),
                "fldChar" => {
                    if let Some(kind) = attr_local(e, "fldCharType") {
                        match kind.to_ascii_lowercase().as_str() {
                            "begin" => {
                                self.field_link.depth += 1;
                                if self.field_link.depth == 1 {
                                    self.field_link.collecting_instr = true;
                                    self.field_link.instr.clear();
                                    self.field_link.active_url = None;
                                }
                            }
                            "separate" if self.field_link.depth == 1 => {
                                self.field_link.collecting_instr = false;
                                self.field_link.active_url =
                                    parse_hyperlink_instr(&self.field_link.instr);
                                self.run_format.link_url = self.active_link_url();
                            }
                            "end" if self.field_link.depth > 0 => {
                                self.field_link.depth -= 1;
                                if self.field_link.depth == 0 {
                                    self.field_link.collecting_instr = false;
                                    self.field_link.instr.clear();
                                    self.field_link.active_url = None;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn on_text(&mut self, text: &str) {
        if self.in_instr_text && self.field_link.collecting_instr {
            if self.field_link.instr.len() < 4096 {
                self.field_link.instr.push_str(text);
            }
            return;
        }
        if self.in_text && !self.run_format.vanish {
            self.run_text.push_str(text);
        }
    }

    fn on_end(&mut self, name: &str) {
        if self.skip_depth > 0 {
            self.skip_depth -= 1;
            return;
        }
        if name == "body" {
            self.in_body = false;
            return;
        }
        if !self.in_body {
            return;
        }

        match name {
            "t" => self.in_text = false,
            "instrText" => self.in_instr_text = false,
            "rPr" => self.in_rpr = false,
            "r" if self.in_run => {
                self.in_run = false;
                self.in_rpr = false;
                self.in_text = false;
                self.in_instr_text = false;
                if !self.run_format.vanish && !self.run_text.is_empty() {
                    let text = std::mem::take(&mut self.run_text);
                    let mut fmt = self.run_format.clone();
                    if fmt.link_url.is_none() {
                        fmt.link_url = self.active_link_url();
                    }
                    self.push_run(text, fmt);
                } else {
                    self.run_text.clear();
                }
            }
            "hyperlink" | "fldSimple" if self.in_paragraph => {
                self.hyperlink_stack.pop();
            }
            "numPr" => self.in_numpr = false,
            "pBdr" => self.in_pbdr = false,
            "pPr" => {
                self.in_ppr = false;
                self.in_numpr = false;
                self.in_pbdr = false;
            }
            "p" if self.in_paragraph => {
                self.in_paragraph = false;
                self.in_ppr = false;
                self.in_numpr = false;
                self.in_pbdr = false;
                let para = std::mem::take(&mut self.paragraph);
                self.flush_paragraph(para);
            }
            "tcPr" if self.table_depth == 1 => self.table.in_tcpr = false,
            "tc" if self.table_depth == 1 && self.table.in_cell => {
                self.table.in_cell = false;
                self.table.in_tcpr = false;
                let cell = self.table.current_cell_parts.join(" ");
                self.table.current_cell_parts.clear();
                if self.table.current_row.len() < MAX_DOCX_TABLE_COLS {
                    self.table.current_row.push(cell);
                }
                for _ in 1..self.table.current_grid_span {
                    if self.table.current_row.len() < MAX_DOCX_TABLE_COLS {
                        self.table.current_row.push(String::new());
                    }
                }
            }
            "tr" if self.table_depth == 1 && self.table.in_row => {
                self.table.in_row = false;
                let row = std::mem::take(&mut self.table.current_row);
                if !row.is_empty() {
                    self.table.rows.push(row);
                }
            }
            "tbl" if self.table_depth > 0 => {
                self.table_depth -= 1;
                if self.table_depth == 0 {
                    let rows = std::mem::take(&mut self.table.rows);
                    self.flush_table(rows);
                }
            }
            _ => {}
        }
    }

    fn active_link_url(&self) -> Option<String> {
        self.hyperlink_stack
            .iter()
            .rev()
            .flatten()
            .next()
            .cloned()
            .or_else(|| self.field_link.active_url.clone())
    }

    fn push_run(&mut self, text: String, format: RunFormat) {
        if let Some(last) = self.paragraph.runs.last_mut()
            && last.format == format
        {
            last.text.push_str(&text);
            return;
        }
        self.paragraph.runs.push(StyledRun { text, format });
    }

    fn flush_paragraph(&mut self, para: ParagraphState) {
        let plain: String = para.runs.iter().map(|r| r.text.as_str()).collect();
        let trimmed_plain = plain.trim();

        if self.table_depth > 0 {
            if !trimmed_plain.is_empty() {
                self.paragraph_count += 1;
                self.word_count += count_words(trimmed_plain);
                let rendered = render_runs(&para.runs, RenderContext::TableCell);
                let cell_text = rendered.trim();
                if !cell_text.is_empty() {
                    self.table.current_cell_parts.push(cell_text.to_owned());
                }
            }
            return;
        }

        if trimmed_plain.is_empty() {
            if (para.has_bottom_border || para.has_page_break)
                && self.last_block != LastBlock::None
                && self.last_block != LastBlock::Rule
            {
                self.emit_block("---", LastBlock::Rule);
            }
            return;
        }

        self.paragraph_count += 1;
        self.word_count += count_words(trimmed_plain);

        let heading_level = para
            .outline_lvl
            .filter(|&lvl| lvl <= 5)
            .map(|lvl| lvl + 1)
            .or_else(|| {
                para.style_id
                    .as_deref()
                    .and_then(|id| self.styles.resolve_heading_level(id))
            });

        if let Some(level) = heading_level {
            let rendered = render_runs(&para.runs, RenderContext::Heading);
            let content = rendered.trim();
            if !content.is_empty() {
                let hashes = "#".repeat(level.clamp(1, 6) as usize);
                self.emit_block(&format!("{hashes} {content}"), LastBlock::Normal);
            }
            return;
        }

        let is_code_para = para
            .style_id
            .as_deref()
            .is_some_and(|id| self.styles.resolve_paragraph_code(id));
        if is_code_para {
            let fence = code_block_fence(&plain);
            let block = format!("{fence}\n{}\n{fence}", plain.trim_end_matches('\n'));
            self.emit_block(&block, LastBlock::Normal);
            return;
        }

        let (style_num_id, style_ilvl) = para
            .style_id
            .as_deref()
            .map(|id| self.styles.resolve_paragraph_num(id))
            .unwrap_or((None, None));
        let num_id = para.num_id.or(style_num_id).filter(|id| id != "0");
        let ilvl = para.ilvl.or(style_ilvl).unwrap_or(0);

        if let Some(num_id) = num_id {
            let def = self.numbering.resolve(&num_id, ilvl);
            let indent = "  ".repeat(ilvl.min(6) as usize);
            let marker = match def.kind {
                ListKind::Bullet => "- ".to_owned(),
                ListKind::Ordered => {
                    self.list_counters
                        .retain(|(id, lvl), _| id != &num_id || *lvl <= ilvl);
                    let entry = self
                        .list_counters
                        .entry((num_id.clone(), ilvl))
                        .and_modify(|n| *n += 1)
                        .or_insert(def.start);
                    format!("{entry}. ")
                }
            };
            let rendered = render_runs(&para.runs, RenderContext::Paragraph);
            let content = rendered.trim();
            if !content.is_empty() {
                let mut line = String::new();
                line.push_str(&indent);
                line.push_str(&marker);
                line.push_str(&content.replace("  \n", &format!("  \n{indent}  ")));
                self.emit_block(&line, LastBlock::List);
            }
            return;
        }

        let is_quote = para
            .style_id
            .as_deref()
            .is_some_and(|id| self.styles.resolve_paragraph_quote(id));
        let rendered = render_runs(&para.runs, RenderContext::Paragraph);
        let content = rendered.trim();
        if !content.is_empty() {
            if is_quote {
                let quoted = content
                    .lines()
                    .map(|l| format!("> {l}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                self.emit_block(&quoted, LastBlock::Normal);
            } else {
                self.emit_block(content, LastBlock::Normal);
            }
        }
    }

    fn flush_table(&mut self, rows: Vec<Vec<String>>) {
        let max_cols = rows.iter().map(Vec::len).max().unwrap_or(0);
        if max_cols == 0 {
            return;
        }
        let max_cols = max_cols.min(MAX_DOCX_TABLE_COLS);
        let mut md = String::new();

        for (row_idx, row) in rows.iter().enumerate() {
            md.push('|');
            for col in 0..max_cols {
                let cell = row.get(col).map(String::as_str).unwrap_or("");
                md.push(' ');
                md.push_str(&escape_table_cell(cell));
                md.push_str(" |");
            }
            if row_idx == 0 {
                md.push_str("\n|");
                for _ in 0..max_cols {
                    md.push_str(" --- |");
                }
            }
            if row_idx + 1 < rows.len() {
                md.push('\n');
            }
        }
        self.emit_block(&md, LastBlock::Normal);
    }

    fn emit_block(&mut self, block: &str, kind: LastBlock) {
        if self.output.truncated || block.is_empty() {
            return;
        }
        if !self.output.is_empty() {
            if self.last_block == LastBlock::List && kind == LastBlock::List {
                self.output.push_str("\n");
            } else {
                self.output.push_str("\n\n");
            }
        }
        self.output.push_str(block);
        self.last_block = kind;
    }

    fn finish_markdown(self) -> String {
        self.output.buf.trim_end().to_owned()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RenderContext {
    Paragraph,
    Heading,
    TableCell,
}

fn render_runs(runs: &[StyledRun], ctx: RenderContext) -> String {
    let mut out = String::new();
    let mut idx = 0;
    while idx < runs.len() {
        if let Some(ref url) = runs[idx].format.link_url {
            let mut end = idx + 1;
            while end < runs.len() && runs[end].format.link_url.as_deref() == Some(url.as_str()) {
                end += 1;
            }
            let mut inner = String::new();
            for r in &runs[idx..end] {
                inner.push_str(&format_single_run(r, ctx, true));
            }
            let (lead, core, trail) = split_outer_whitespace(&inner);
            out.push_str(lead);
            if !core.is_empty() {
                out.push('[');
                out.push_str(&escape_link_label(core));
                out.push_str("](");
                out.push_str(url);
                out.push(')');
            }
            out.push_str(trail);
            idx = end;
        } else {
            out.push_str(&format_single_run(&runs[idx], ctx, false));
            idx += 1;
        }
    }
    out
}

fn format_single_run(run: &StyledRun, ctx: RenderContext, in_link: bool) -> String {
    let normalized = normalize_run_text(&run.text, ctx);
    let (lead, core, trail) = split_outer_whitespace(&normalized);
    if core.is_empty() {
        return normalized;
    }

    let mut formatted = if run.format.code {
        format_code_span(core)
    } else {
        escape_markdown_inline(core, ctx, in_link)
    };

    if !run.format.code {
        let apply_bold = run.format.bold && ctx != RenderContext::Heading;
        let apply_italic = run.format.italic;
        let apply_strike = run.format.strike;
        if apply_bold && apply_italic {
            formatted = format!("***{formatted}***");
        } else if apply_bold {
            formatted = format!("**{formatted}**");
        } else if apply_italic {
            formatted = format!("*{formatted}*");
        }
        if apply_strike {
            formatted = format!("~~{formatted}~~");
        }
    }

    format!("{lead}{formatted}{trail}")
}

fn normalize_run_text(raw: &str, ctx: RenderContext) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\r' => {}
            '\n' => match ctx {
                RenderContext::Paragraph => out.push_str("  \n"),
                RenderContext::Heading | RenderContext::TableCell => out.push(' '),
            },
            '\t' => match ctx {
                RenderContext::Paragraph => out.push_str("    "),
                RenderContext::Heading | RenderContext::TableCell => out.push(' '),
            },
            _ => out.push(ch),
        }
    }
    out
}

fn split_outer_whitespace(s: &str) -> (&str, &str, &str) {
    let trimmed_start = s.trim_start_matches([' ', '\t']);
    let lead_len = s.len() - trimmed_start.len();
    let core = trimmed_start.trim_end_matches([' ', '\t']);
    let trail_start = lead_len + core.len();
    (&s[..lead_len], core, &s[trail_start..])
}

fn escape_markdown_inline(s: &str, ctx: RenderContext, in_link: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' | '*' | '_' | '`' | '~' => {
                out.push('\\');
                out.push(ch);
            }
            '[' | ']' if !in_link => {
                out.push('\\');
                out.push(ch);
            }
            '|' if ctx == RenderContext::TableCell => {
                out.push_str("\\|");
            }
            _ => out.push(ch),
        }
    }
    out
}

fn escape_link_label(s: &str) -> String {
    s.replace('[', "\\[").replace(']', "\\]")
}

fn escape_table_cell(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_backslash = false;
    for ch in s.chars() {
        match ch {
            '\r' | '\n' => {
                out.push(' ');
                prev_backslash = false;
            }
            '|' if !prev_backslash => {
                out.push_str("\\|");
                prev_backslash = false;
            }
            '\\' => {
                out.push('\\');
                prev_backslash = !prev_backslash;
            }
            _ => {
                out.push(ch);
                prev_backslash = false;
            }
        }
    }
    out.trim().to_owned()
}

fn format_code_span(core: &str) -> String {
    let mut max_ticks = 0_usize;
    let mut run = 0_usize;
    for ch in core.chars() {
        if ch == '`' {
            run += 1;
            max_ticks = max_ticks.max(run);
        } else {
            run = 0;
        }
    }
    let fence = "`".repeat(max_ticks + 1);
    let needs_pad = core.starts_with('`')
        || core.ends_with('`')
        || (core.starts_with(' ') && core.ends_with(' '));
    if needs_pad {
        format!("{fence} {core} {fence}")
    } else {
        format!("{fence}{core}{fence}")
    }
}

fn code_block_fence(text: &str) -> String {
    let mut max_ticks = 2_usize;
    let mut run = 0_usize;
    for ch in text.chars() {
        if ch == '`' {
            run += 1;
            max_ticks = max_ticks.max(run);
        } else {
            run = 0;
        }
    }
    "`".repeat(max_ticks + 1)
}

fn parse_hyperlink_instr(instr: &str) -> Option<String> {
    let trimmed = instr.trim();
    let upper = trimmed.to_ascii_uppercase();
    let pos = upper.find("HYPERLINK")?;
    let rest = trimmed[pos + "HYPERLINK".len()..].trim_start();
    if let Some(after_quote) = rest.strip_prefix('"') {
        let end = after_quote.find('"')?;
        return sanitize_external_url(&after_quote[..end]);
    }
    let token = rest.split_whitespace().next()?;
    sanitize_external_url(token)
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2FA1F
    )
}

fn count_words(text: &str) -> u64 {
    let mut count = 0_u64;
    let mut in_word = false;
    for ch in text.chars() {
        if is_cjk(ch) {
            if in_word {
                count += 1;
                in_word = false;
            }
            count += 1;
        } else if ch.is_alphanumeric() {
            in_word = true;
        } else if in_word {
            count += 1;
            in_word = false;
        }
    }
    if in_word {
        count += 1;
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

    fn build_docx(entries: &[(&str, &str)]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = ZipWriter::new(&mut cursor);
            let options =
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            for (name, content) in entries {
                zip.start_file(*name, options).expect("start zip entry");
                zip.write_all(content.as_bytes()).expect("write zip entry");
            }
            zip.finish().expect("finish zip");
        }
        cursor.into_inner()
    }

    #[test]
    fn extracts_headings_inline_styles_lists_tables_links_and_cjk() {
        let styles = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:style w:type="paragraph" w:styleId="Heading1">
    <w:name w:val="heading 1"/>
    <w:pPr><w:outlineLvl w:val="0"/></w:pPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="ZhH2">
    <w:name w:val="标题 2"/>
  </w:style>
  <w:style w:type="character" w:styleId="CodeChar">
    <w:name w:val="Code"/>
    <w:rPr><w:rFonts w:ascii="Menlo"/></w:rPr>
  </w:style>
</w:styles>"#;

        let numbering = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:abstractNum w:abstractNumId="1">
    <w:lvl w:ilvl="0"><w:numFmt w:val="bullet"/></w:lvl>
    <w:lvl w:ilvl="1"><w:numFmt w:val="bullet"/></w:lvl>
  </w:abstractNum>
  <w:abstractNum w:abstractNumId="2">
    <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/></w:lvl>
  </w:abstractNum>
  <w:num w:numId="10"><w:abstractNumId w:val="1"/></w:num>
  <w:num w:numId="20"><w:abstractNumId w:val="2"/></w:num>
</w:numbering>"#;

        let rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com/docs?a=1&amp;b=(2)" TargetMode="External"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="javascript:alert(1)" TargetMode="External"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="mailto:team@example.com" TargetMode="External"/>
</Relationships>"#;

        let core = r#"<?xml version="1.0" encoding="UTF-8"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties"
                   xmlns:dc="http://purl.org/dc/elements/1.1/">
  <dc:title>Q4 Architecture Report</dc:title>
  <dc:creator>Ada Lovelace</dc:creator>
</cp:coreProperties>"#;

        let document = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:body>
    <w:p>
      <w:pPr><w:pStyle w:val="Heading1"/></w:pPr>
      <w:r><w:t>项目总览</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:pStyle w:val="ZhH2"/></w:pPr>
      <w:r><w:t>核心指标 &amp; 进度</w:t></w:r>
    </w:p>
    <w:p>
      <w:r><w:rPr><w:b/></w:rPr><w:t>加粗</w:t></w:r>
      <w:r><w:rPr><w:b/></w:rPr><w:t>合并</w:t></w:r>
      <w:r><w:t xml:space="preserve"> 与 </w:t></w:r>
      <w:r><w:rPr><w:i/></w:rPr><w:t>斜体</w:t></w:r>
      <w:r><w:t xml:space="preserve"> 和 </w:t></w:r>
      <w:r><w:rPr><w:strike/></w:rPr><w:t>删除线</w:t></w:r>
      <w:r><w:t xml:space="preserve"> 以及 </w:t></w:r>
      <w:r><w:rPr><w:rStyle w:val="CodeChar"/></w:rPr><w:t>cargo test</w:t></w:r>
      <w:r><w:br/><w:t>第二行</w:t></w:r>
    </w:p>
    <w:p>
      <w:hyperlink r:id="rId1"><w:r><w:t>安全外链</w:t></w:r></w:hyperlink>
      <w:r><w:t xml:space="preserve"> / </w:t></w:r>
      <w:hyperlink r:id="rId2"><w:r><w:t>危险脚本</w:t></w:r></w:hyperlink>
      <w:r><w:t xml:space="preserve"> / </w:t></w:r>
      <w:hyperlink r:id="rId3"><w:r><w:t>联系邮箱</w:t></w:r></w:hyperlink>
    </w:p>
    <w:p>
      <w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="10"/></w:numPr></w:pPr>
      <w:r><w:t>无序第一项</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:numPr><w:ilvl w:val="1"/><w:numId w:val="10"/></w:numPr></w:pPr>
      <w:r><w:t>嵌套子项</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="20"/></w:numPr></w:pPr>
      <w:r><w:t>步骤一</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="20"/></w:numPr></w:pPr>
      <w:r><w:t>步骤二</w:t></w:r>
    </w:p>
    <w:tbl>
      <w:tr>
        <w:tc><w:p><w:r><w:t>模块</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>说明 | 备注</w:t></w:r></w:p></w:tc>
      </w:tr>
      <w:tr>
        <w:tc><w:p><w:r><w:t>Parser</w:t></w:r></w:p></w:tc>
        <w:tc>
          <w:p><w:r><w:t>Line A</w:t></w:r></w:p>
          <w:p><w:r><w:t>Line B</w:t></w:r></w:p>
        </w:tc>
      </w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;

        let bytes = build_docx(&[
            ("word/styles.xml", styles),
            ("word/numbering.xml", numbering),
            ("word/_rels/document.xml.rels", rels),
            ("docProps/core.xml", core),
            ("word/document.xml", document),
        ]);

        let parsed = parse_docx(Cursor::new(bytes), &AtomicBool::new(false)).expect("parse docx");
        assert_eq!(parsed.title.as_deref(), Some("Q4 Architecture Report"));
        assert_eq!(parsed.author.as_deref(), Some("Ada Lovelace"));
        assert!(!parsed.truncated);
        assert!(parsed.word_count >= 25);
        assert!(parsed.paragraph_count >= 10);

        assert!(parsed.markdown.contains("# 项目总览"));
        assert!(parsed.markdown.contains("## 核心指标 & 进度"));
        assert!(
            parsed
                .markdown
                .contains("**加粗合并** 与 *斜体* 和 ~~删除线~~ 以及 `cargo test`")
        );
        assert!(
            parsed
                .markdown
                .contains("[安全外链](https://example.com/docs?a=1&b=%282%29)")
        );
        assert!(
            parsed
                .markdown
                .contains("[联系邮箱](mailto:team@example.com)")
        );
        assert!(parsed.markdown.contains("危险脚本"));
        assert!(!parsed.markdown.contains("javascript:"));
        assert!(parsed.markdown.contains("- 无序第一项\n  - 嵌套子项"));
        assert!(parsed.markdown.contains("1. 步骤一\n2. 步骤二"));
        assert!(parsed.markdown.contains("| 模块 | 说明 \\| 备注 |"));
        assert!(parsed.markdown.contains("| --- | --- |"));
        assert!(parsed.markdown.contains("| Parser | Line A Line B |"));
    }

    #[test]
    fn enforces_xml_bomb_decompression_cap_and_output_truncation() {
        // 1. XML bomb whose uncompressed payload exceeds max_xml_bytes (e.g. giant comment).
        let huge_comment = "A".repeat(4096);
        let bomb_xml = format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><!--{huge_comment}--><w:p><w:r><w:t>ok</w:t></w:r></w:p></w:body></w:document>"#
        );
        let bomb_bytes = build_docx(&[("word/document.xml", &bomb_xml)]);
        let err = parse_docx_with_limits(
            Cursor::new(bomb_bytes),
            DocxParseLimits {
                max_xml_bytes: 1024,
                max_output_bytes: 4096,
            },
            &AtomicBool::new(false),
        )
        .expect_err("must reject XML bomb");
        assert_eq!(err, DocxParseError::Invalid(DocxInvalidReason::XmlTooLarge));

        // 2. Output character cap gracefully truncates at a valid UTF-8 boundary (Chinese text).
        let long_cjk = "中文内容测试".repeat(120);
        let long_xml = format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>{long_cjk}</w:t></w:r></w:p></w:body></w:document>"#
        );
        let long_bytes = build_docx(&[("word/document.xml", &long_xml)]);
        let parsed = parse_docx_with_limits(
            Cursor::new(long_bytes),
            DocxParseLimits {
                max_xml_bytes: 1024 * 1024,
                max_output_bytes: 100,
            },
            &AtomicBool::new(false),
        )
        .expect("must truncate gracefully");
        assert!(parsed.truncated);
        assert!(parsed.markdown.len() <= 100);
        assert!(!parsed.markdown.is_empty());
    }

    #[test]
    fn rejects_corrupt_zip_encrypted_ole2_missing_document_and_xxe() {
        // Corrupt archive
        let corrupt = parse_docx(
            Cursor::new(b"not a zip at all".to_vec()),
            &AtomicBool::new(false),
        );
        assert_eq!(
            corrupt,
            Err(DocxParseError::Invalid(DocxInvalidReason::CorruptArchive))
        );

        // Encrypted OLE2 CFBF container
        let mut ole2 = OLE2_MAGIC.to_vec();
        ole2.extend_from_slice(&[0_u8; 64]);
        let enc = parse_docx(Cursor::new(ole2), &AtomicBool::new(false));
        assert_eq!(enc, Err(DocxParseError::Encrypted));

        // Missing word/document.xml (and ignores traversal entries)
        let missing = build_docx(&[("../word/document.xml", "<w:document/>")]);
        let res = parse_docx(Cursor::new(missing), &AtomicBool::new(false));
        assert_eq!(
            res,
            Err(DocxParseError::Invalid(DocxInvalidReason::MissingDocument))
        );

        // XXE DTD entity is never expanded
        let xxe_doc = r#"<?xml version="1.0"?>
<!DOCTYPE foo [ <!ENTITY secret SYSTEM "file:///etc/passwd"> ]>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:p><w:r><w:t>Hello &secret; World</w:t></w:r></w:p></w:body>
</w:document>"#;
        let xxe_bytes = build_docx(&[("word/document.xml", xxe_doc)]);
        let parsed = parse_docx(Cursor::new(xxe_bytes), &AtomicBool::new(false)).expect("xxe safe");
        assert!(!parsed.markdown.contains("root:"));
        assert!(parsed.markdown.contains("Hello"));
        assert!(parsed.markdown.contains("World"));

        // EncryptedPackage ZIP entry
        let enc_pkg = build_docx(&[("EncryptedPackage", "ciphertext")]);
        assert_eq!(
            parse_docx(Cursor::new(enc_pkg), &AtomicBool::new(false)),
            Err(DocxParseError::Encrypted)
        );
    }

    #[test]
    fn handles_field_hyperlinks_tracked_deletions_fallback_vanish_and_grid_span() {
        let styles = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:style w:type="paragraph" w:styleId="CustomQuote">
    <w:name w:val="Quote"/>
  </w:style>
</w:styles>"#;
        let document = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006">
  <w:body>
    <w:p>
      <w:pPr><w:pStyle w:val="CustomQuote"/></w:pPr>
      <w:r><w:t>Quoted line</w:t></w:r>
      <w:del><w:r><w:t>DELETED</w:t></w:r></w:del>
      <w:r><w:rPr><w:vanish/></w:rPr><w:t>HIDDEN</w:t></w:r>
      <mc:Fallback><w:r><w:t>DUPLICATE</w:t></w:r></mc:Fallback>
    </w:p>
    <w:p>
      <w:fldSimple w:instr='HYPERLINK "https://maka.example/guide"'>
        <w:r><w:t>Field Guide</w:t></w:r>
      </w:fldSimple>
      <w:r><w:t xml:space="preserve"> / </w:t></w:r>
      <w:fldSimple w:instr='HYPERLINK "javascript:evil()"'>
        <w:r><w:t>Blocked Field</w:t></w:r>
      </w:fldSimple>
    </w:p>
    <w:tbl>
      <w:tr>
        <w:tc><w:tcPr><w:gridSpan w:val="2"/></w:tcPr><w:p><w:r><w:t>Merged Header</w:t></w:r></w:p></w:tc>
      </w:tr>
      <w:tr>
        <w:tc><w:p><w:r><w:t>Left</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>Right</w:t></w:r></w:p></w:tc>
      </w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;
        let bytes = build_docx(&[("word/styles.xml", styles), ("word/document.xml", document)]);
        let parsed = parse_docx(Cursor::new(bytes), &AtomicBool::new(false)).expect("parse");
        assert!(parsed.markdown.contains("> Quoted line"));
        assert!(!parsed.markdown.contains("DELETED"));
        assert!(!parsed.markdown.contains("HIDDEN"));
        assert!(!parsed.markdown.contains("DUPLICATE"));
        assert!(
            parsed
                .markdown
                .contains("[Field Guide](https://maka.example/guide)")
        );
        assert!(parsed.markdown.contains("Blocked Field"));
        assert!(!parsed.markdown.contains("javascript:"));
        assert!(parsed.markdown.contains("| Merged Header |  |"));
        assert!(parsed.markdown.contains("| Left | Right |"));
    }
}
