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

pub use maka_fs_tools::files::{
    DEFAULT_SPREADSHEET_PAGE_ROWS, DirectoryListCursor, DirectoryListEntry, DirectoryListPage,
    FileChange, FileContent, FileCursor, FileEntry, FileKind, FilePage, FileUnavailable,
    MAX_RANGE_BASE64_BYTES, MAX_RANGE_BYTES, MAX_SPREADSHEET_PAGE_ROWS, MAX_SPREADSHEET_ROWS,
    SpreadsheetInvalidReason,
};

const _: () = assert!(MAX_RANGE_BYTES == 262_144);
const _: () = assert!(MAX_RANGE_BASE64_BYTES == 349_528);
const _: () = assert!(MAX_SPREADSHEET_ROWS == 20_000);
const _: () = assert!(MAX_SPREADSHEET_PAGE_ROWS == 1_000);
const _: () = assert!(DEFAULT_SPREADSHEET_PAGE_ROWS == 400);
pub use maka_fs_tools::path::{FileReadPath, WorkspacePath};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentFileListRead")]
pub struct FileListRead {
    pub session_id: String,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<WorkspacePath>")]
    pub path: Option<WorkspacePath>,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<FileCursor>")]
    pub after: Option<FileCursor>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentDirectoryListRead")]
pub struct DirectoryListRead {
    pub session_id: String,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<FileReadPath>")]
    pub path: Option<FileReadPath>,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<DirectoryListCursor>")]
    pub after: Option<DirectoryListCursor>,
}

/// Workspace-relative file suggestions from the selected completion context.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentFileCandidatesRead")]
pub struct FileCandidatesRead {
    pub target: super::CompletionTarget,
    /// Omission or null selects the workspace root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory: Option<WorkspacePath>,
    /// Empty or whitespace browses the selected directory's direct files and directories.
    /// Otherwise, matches direct entries when `directory` is set, or fuzzy-searches descendants of the workspace root.
    pub query: String,
    /// When true, omit non-directory entries from the result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directories_only: Option<bool>,
}

/// An emitted batch of path observations; null final completion ends the subscription.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentFileCandidates")]
pub struct FileCandidates {
    pub entries: Vec<FileEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentFileWatch")]
pub struct FileWatch {
    pub session_id: String,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<WorkspacePath>")]
    pub path: Option<WorkspacePath>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentFileLinkRead")]
pub struct FileLinkRead {
    pub session_id: String,
    /// Exact percent-decoded Markdown path bytes.
    pub path_bytes: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentWorkspaceFileReveal")]
pub struct WorkspaceFileReveal {
    pub session_id: String,
    pub path: FileReadPath,
}

/// A workspace file, Host-local external file, or session attachment selected for read-only preview.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
#[schemars(rename = "AgentFileReadTarget")]
pub enum FileReadTarget {
    Workspace(WorkspacePath),
    External {
        absolute: String,
    },
    Attachment {
        attachment: super::AttachmentImageSource,
    },
}

/// One bounded current-file capture. A version is a precondition, never read authority.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentFileRead")]
pub struct FileRead {
    pub session_id: String,
    pub path: FileReadTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 71, max = 71), regex(pattern = "^sha256:[a-f0-9]{64}$"))]
    pub expected_version: Option<String>,
    /// When true (e.g. inline Markdown image rendering), stop after sniffing the
    /// header if the file is not a supported image instead of buffering and streaming text.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub image_only: bool,
}

/// All parts are subscription items; only End admits a complete preview.
/// Offsets and byte counts refer to original bytes, not Base64 or UTF-16 lengths.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentFileReadPart")]
pub enum FileReadPart {
    Begin {
        version: String,
        digest: String,
        bytes: u64,
        content: FileContent,
    },
    Chunk {
        offset: u64,
        #[schemars(length(max = 43_692))]
        data: String,
    },
    End {
        version: String,
        digest: String,
        bytes: u64,
    },
    Absent,
    Changed,
    Binary {
        bytes: u64,
    },
    Unsupported {
        file_kind: FileKind,
    },
}

/// One bounded byte-range read for binary preview (e.g. PDF pagination).
/// A version is a consistency precondition, never read authority.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentFileRangeRead")]
pub struct FileRangeRead {
    pub session_id: String,
    pub path: FileReadTarget,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub offset: u64,
    #[schemars(range(min = 1, max = 262_144u32))]
    pub limit: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 71, max = 71), regex(pattern = "^sha256:[a-f0-9]{64}$"))]
    pub expected_version: Option<String>,
}

/// Result of a bounded byte-range read.
/// Offsets and byte counts refer to raw file bytes, not Base64 string lengths.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentFileRangeResult")]
pub enum FileRangeResult {
    Ready {
        #[schemars(length(max = 349_528))]
        data_base64: String,
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        offset: u64,
        #[schemars(range(max = 262_144u64))]
        bytes_read: u64,
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        total_bytes: u64,
        eof: bool,
        #[schemars(length(min = 71, max = 71), regex(pattern = "^sha256:[a-f0-9]{64}$"))]
        version: String,
        #[schemars(length(min = 1))]
        mime_type: String,
    },
    VersionMismatch {
        #[schemars(length(min = 71, max = 71), regex(pattern = "^sha256:[a-f0-9]{64}$"))]
        current_version: String,
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        total_bytes: u64,
    },
    Absent,
    Unsupported {
        file_kind: FileKind,
    },
}

/// Reason a `.docx` archive could not be extracted for preview.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentDocxInvalidReason")]
pub enum DocxInvalidReason {
    CorruptArchive,
    MissingDocument,
    MalformedXml,
    XmlTooLarge,
}

/// One bounded read-only OOXML (`.docx`) preview extraction request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentDocxPreviewRead")]
pub struct DocxPreviewRead {
    pub session_id: String,
    pub path: FileReadTarget,
}

/// Extracted Markdown and metadata from an authorized `.docx` file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentDocxPreviewResult")]
pub enum DocxPreviewResult {
    Ready {
        #[schemars(length(min = 71, max = 71), regex(pattern = "^sha256:[a-f0-9]{64}$"))]
        version: String,
        #[schemars(length(min = 71, max = 71), regex(pattern = "^sha256:[a-f0-9]{64}$"))]
        range_version: String,
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        bytes: u64,
        markdown: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        author: Option<String>,
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        paragraph_count: u64,
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        word_count: u64,
        truncated: bool,
    },
    Absent,
    Changed,
    Unsupported {
        file_kind: FileKind,
    },
    Encrypted {
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        bytes: u64,
    },
    Invalid {
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        bytes: u64,
        reason: DocxInvalidReason,
    },
}

fn default_spreadsheet_page_rows() -> u32 {
    DEFAULT_SPREADSHEET_PAGE_ROWS
}

/// One bounded spreadsheet preview page (.xlsx / .xlsm / .xls / .xlsb / .ods).
/// A version is a consistency precondition, never read authority.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentSpreadsheetPreviewRead")]
pub struct SpreadsheetPreviewRead {
    pub session_id: String,
    pub path: FileReadTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<String>,
    #[serde(default)]
    #[schemars(range(max = 20_000u32))]
    pub row_offset: u32,
    #[serde(default = "default_spreadsheet_page_rows")]
    #[schemars(range(min = 1, max = 1_000u32))]
    pub row_limit: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 71, max = 71), regex(pattern = "^sha256:[a-f0-9]{64}$"))]
    pub expected_version: Option<String>,
}

/// Result of a bounded spreadsheet preview query.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentSpreadsheetPreviewResult")]
pub enum SpreadsheetPreviewResult {
    Ready {
        #[schemars(length(min = 71, max = 71), regex(pattern = "^sha256:[a-f0-9]{64}$"))]
        version: String,
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        file_bytes: u64,
        sheets: Vec<String>,
        total_sheets: u32,
        sheets_truncated: bool,
        active_sheet: String,
        active_sheet_index: u32,
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
        row_offset: u32,
        total_rows: u32,
        total_cols: u32,
        rows_truncated: bool,
        cols_truncated: bool,
        omitted_rows: u32,
        omitted_cols: u32,
        cells_truncated: bool,
    },
    VersionMismatch {
        #[schemars(length(min = 71, max = 71), regex(pattern = "^sha256:[a-f0-9]{64}$"))]
        current_version: String,
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        total_bytes: u64,
    },
    TooLarge {
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        bytes: u64,
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        max_bytes: u64,
    },
    Invalid {
        reason: SpreadsheetInvalidReason,
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        bytes: u64,
    },
    Absent,
    Unsupported {
        file_kind: FileKind,
    },
}

/// One bounded, SSRF-checked public HTTPS raster image fetch for Stage preview.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentRemoteImageRead")]
pub struct RemoteImageRead {
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[schemars(length(min = 1, max = 2048))]
    pub url: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentSaveFile")]
pub struct SaveFile {
    pub session_id: String,
    pub path: WorkspacePath,
    pub expected_version: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AgentSaveFileResult")]
pub enum SaveFileResult {
    Saved { version: String },
    Conflict,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::{MethodMode, contract};
    use maka_plugin_core::contract::Interface;

    #[test]
    fn read_file_range_contract_invariants() {
        let Interface::Service { methods } = contract().interface else {
            panic!("expected service interface");
        };
        let rpc = methods
            .get("readFileRange")
            .expect("readFileRange registered on agent contract");
        assert_eq!(rpc.mode, MethodMode::Query);
        let input_schema = serde_json::to_value(&rpc.input).unwrap();
        assert_eq!(input_schema["properties"]["limit"]["minimum"], 1);
        assert_eq!(
            input_schema["properties"]["limit"]["maximum"],
            MAX_RANGE_BYTES
        );

        let docx_rpc = methods
            .get("readDocxPreview")
            .expect("readDocxPreview registered on agent contract");
        assert_eq!(docx_rpc.mode, MethodMode::Query);
    }

    #[test]
    fn preview_spreadsheet_contract_invariants() {
        let Interface::Service { methods } = contract().interface else {
            panic!("expected service interface");
        };
        let rpc = methods
            .get("previewSpreadsheet")
            .expect("previewSpreadsheet registered on agent contract");
        assert_eq!(rpc.mode, MethodMode::Query);
        let input_schema = serde_json::to_value(&rpc.input).unwrap();
        assert_eq!(input_schema["properties"]["rowLimit"]["minimum"], 1);
        assert_eq!(
            input_schema["properties"]["rowLimit"]["maximum"],
            MAX_SPREADSHEET_PAGE_ROWS
        );
        assert_eq!(
            input_schema["properties"]["rowOffset"]["maximum"],
            MAX_SPREADSHEET_ROWS
        );
    }
}
