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

use serde::{Deserialize, Serialize};

pub const ATTACHMENT_RESOURCE_PREFIX: &str = "maka://runtime/attachments/";
/// Representation threshold for external agents (not an admission limit):
/// small UTF-8 text/JSON attachments up to 64 KiB stay inline in the prompt
/// so the agent avoids an extra read round-trip, while larger text payloads
/// materialize as read-only local files to keep CLI/JSON-RPC frames bounded.
pub const MAX_INLINE_EXTERNAL_TEXT_BYTES: usize = 64 * 1024;

pub fn native_image_extension(mime: &str) -> Option<&'static str> {
    match mime {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        _ => None,
    }
}

/// Produce a single-component, cross-platform safe filename while preserving
/// the original extension so external agents and tools recognize media types.
pub fn sanitize_attachment_filename(name: &str) -> String {
    const MAX_BYTES: usize = 120;
    const MAX_EXT_BYTES: usize = 16;

    let leaf = name
        .rsplit(['/', '\\'])
        .find(|segment| !segment.is_empty())
        .unwrap_or("");
    let cleaned: String = leaf
        .chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                ch
            }
        })
        .collect();
    let trimmed = cleaned.trim_end_matches([' ', '.']);
    if trimmed.is_empty() || trimmed.chars().all(|ch| ch == '.' || ch == ' ') {
        return "attachment".to_owned();
    }
    let mut safe = if trimmed.len() <= MAX_BYTES {
        trimmed.to_owned()
    } else {
        let ext = trimmed
            .rsplit_once('.')
            .filter(|(stem, ext)| !stem.is_empty() && !ext.is_empty() && ext.len() < MAX_EXT_BYTES)
            .map(|(_, ext)| ext);
        if let Some(ext) = ext {
            let suffix_len = ext.len() + 1;
            let stem_budget = MAX_BYTES.saturating_sub(suffix_len);
            let stem = truncate_utf8(trimmed, stem_budget).trim_end_matches([' ', '.']);
            if stem.is_empty() {
                format!("attachment.{ext}")
            } else {
                format!("{stem}.{ext}")
            }
        } else {
            let stem = truncate_utf8(trimmed, MAX_BYTES).trim_end_matches([' ', '.']);
            if stem.is_empty() {
                "attachment".to_owned()
            } else {
                stem.to_owned()
            }
        }
    };
    if is_windows_reserved_name(&safe) {
        safe.insert(0, '_');
    }
    safe
}

fn truncate_utf8(value: &str, max_bytes: usize) -> &str {
    if value.len() <= max_bytes {
        return value;
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Image signatures are fixed-offset; PDF permits a bounded leading preamble.
pub fn sniff_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if bytes.starts_with(b"\xff\xd8\xff") {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        return Some("image/webp");
    }
    bytes[..bytes.len().min(1024)]
        .windows(5)
        .any(|window| window == b"%PDF-")
        .then_some("application/pdf")
}

pub fn sniff_binary_mime(bytes: &[u8]) -> Option<&'static str> {
    if let Some(mime) = sniff_mime(bytes) {
        return Some(mime);
    }
    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]);
    let text = text.trim_start_matches(js_whitespace).to_ascii_lowercase();
    let svg = |text: &str| {
        text.strip_prefix("<svg")
            .and_then(|rest| rest.chars().next())
            .is_some_and(|c| c == '>' || js_whitespace(c))
    };
    (svg(&text)
        || (text.starts_with("<?xml") && text.match_indices("<svg").any(|(i, _)| svg(&text[i..]))))
    .then_some("image/svg+xml")
}
fn js_whitespace(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

impl AttachmentKind {
    pub fn from_metadata(mime_type: &str, name: &str) -> Self {
        let mime = mime_type.to_lowercase();
        if mime.starts_with("image/") {
            return Self::Image;
        }
        if mime == "application/pdf" {
            return Self::Pdf;
        }
        let name = name.to_lowercase();
        match name.rsplit_once('.').map(|(_, extension)| extension) {
            Some("docx" | "doc" | "xlsx" | "xls" | "pptx" | "ppt") => Self::Doc,
            Some(
                "c" | "cc" | "cpp" | "cs" | "css" | "go" | "h" | "hpp" | "java" | "js" | "json"
                | "jsx" | "kt" | "mjs" | "cjs" | "php" | "py" | "rb" | "rs" | "sh" | "sql"
                | "svelte" | "swift" | "ts" | "tsx" | "vue" | "yaml" | "yml" | "zsh",
            ) => Self::Code,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttachmentRef {
    pub kind: AttachmentKind,
    pub name: String,
    pub mime_type: String,
    pub bytes: u64,
    #[serde(rename = "ref")]
    pub storage_ref: StorageRef,
}

impl AttachmentRef {
    pub fn text_bytes(&self) -> usize {
        let (scope, locator) = match &self.storage_ref {
            StorageRef::SessionFile {
                session_id,
                relative_path,
            } => (session_id.as_str(), relative_path.as_str()),
            StorageRef::WorkspaceFile { relative_path } => ("", relative_path.as_str()),
            StorageRef::ExternalFile { absolute_path } => ("", absolute_path.as_str()),
            StorageRef::SessionContext { session_id, ref_id } => {
                (session_id.as_str(), ref_id.as_str())
            }
        };
        [self.name.as_str(), self.mime_type.as_str(), scope, locator]
            .into_iter()
            .fold(0usize, |bytes, text| bytes.saturating_add(text.len()))
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKind {
    Image,
    Pdf,
    Doc,
    Code,
    Other,
}
/// Canonical references; client admission must reject host-owned Session context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum StorageRef {
    SessionContext {
        session_id: String,
        ref_id: String,
    },
    SessionFile {
        session_id: String,
        relative_path: String,
    },
    WorkspaceFile {
        relative_path: String,
    },
    ExternalFile {
        absolute_path: String,
    },
}

impl StorageRef {
    /// The execution supplies Session authority; the opaque URI never does.
    pub fn resource_ref(&self) -> Option<String> {
        match self {
            Self::SessionFile { relative_path, .. }
                if crate::interaction::entity_id(relative_path).is_ok() =>
            {
                Some(format!("{ATTACHMENT_RESOURCE_PREFIX}{relative_path}"))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_attachment_filename_preserves_extensions_and_blocks_traversal() {
        assert_eq!(
            sanitize_attachment_filename("workgroup-weird.mp4"),
            "workgroup-weird.mp4"
        );
        assert_eq!(
            sanitize_attachment_filename("录屏 2026.mov"),
            "录屏 2026.mov"
        );
        assert_eq!(sanitize_attachment_filename("../../etc/passwd"), "passwd");
        assert_eq!(
            sanitize_attachment_filename(r"C:\Users\demo\report:final?.pdf"),
            "report_final_.pdf"
        );
        assert_eq!(sanitize_attachment_filename(".."), "attachment");
        assert_eq!(sanitize_attachment_filename("..."), "attachment");
        assert_eq!(sanitize_attachment_filename("CON.txt"), "_CON.txt");
        assert_eq!(sanitize_attachment_filename("nul"), "_nul");

        let long = format!("{}.mp4", "a".repeat(200));
        let sanitized = sanitize_attachment_filename(&long);
        assert!(sanitized.len() <= 120);
        assert!(sanitized.ends_with(".mp4"));
    }
}
