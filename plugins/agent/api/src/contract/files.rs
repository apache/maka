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
    FileChange, FileContent, FileCursor, FileEntry, FileKind, FilePage, FileUnavailable,
    MAX_BINARY_PREVIEW_BYTES, MAX_RANGE_BASE64_BYTES, MAX_RANGE_BYTES,
};

const _: () = assert!(MAX_RANGE_BYTES == 262_144);
const _: () = assert!(MAX_RANGE_BASE64_BYTES == 349_528);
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

/// One bounded current-file capture. A version is a precondition, never read authority.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentFileRead")]
pub struct FileRead {
    pub session_id: String,
    pub path: FileReadPath,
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
    pub path: FileReadPath,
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
    TooLarge {
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        total_bytes: u64,
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        max_bytes: u64,
    },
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
    use serde_json::json;

    #[test]
    fn file_range_read_and_result_wire_shapes_and_schema() {
        let version = format!("sha256:{}", "a".repeat(64));
        let request: FileRangeRead = serde_json::from_value(json!({
            "sessionId": "s1",
            "path": { "bytesBase64": "ZG9jLnBkZg==" },
            "offset": 0,
            "limit": 65536,
            "expectedVersion": version,
        }))
        .expect("valid workspace range request");
        assert_eq!(request.session_id, "s1");
        assert_eq!(request.offset, 0);
        assert_eq!(request.limit, 65536);
        assert_eq!(request.expected_version.as_deref(), Some(version.as_str()));

        // Unknown fields must be rejected.
        assert!(
            serde_json::from_value::<FileRangeRead>(json!({
                "sessionId": "s1",
                "path": { "bytesBase64": "ZG9jLnBkZg==" },
                "offset": 0,
                "limit": 64,
                "extra": true
            }))
            .is_err()
        );

        let ready = FileRangeResult::Ready {
            data_base64: "JVBERi0xLjYK".into(),
            offset: 0,
            bytes_read: 9,
            total_bytes: 1024,
            eof: false,
            version: version.clone(),
            mime_type: "application/pdf".into(),
        };
        assert_eq!(
            serde_json::to_value(&ready).unwrap(),
            json!({
                "kind": "ready",
                "dataBase64": "JVBERi0xLjYK",
                "offset": 0,
                "bytesRead": 9,
                "totalBytes": 1024,
                "eof": false,
                "version": version,
                "mimeType": "application/pdf"
            })
        );

        let mismatch = FileRangeResult::VersionMismatch {
            current_version: version.clone(),
            total_bytes: 2048,
        };
        assert_eq!(
            serde_json::to_value(&mismatch).unwrap(),
            json!({
                "kind": "version_mismatch",
                "currentVersion": version,
                "totalBytes": 2048
            })
        );
        assert_eq!(
            serde_json::to_value(FileRangeResult::Absent).unwrap(),
            json!({ "kind": "absent" })
        );
        assert_eq!(
            serde_json::to_value(FileRangeResult::Unsupported {
                file_kind: FileKind::Directory,
            })
            .unwrap(),
            json!({ "kind": "unsupported", "fileKind": "directory" })
        );
        assert_eq!(
            serde_json::to_value(FileRangeResult::TooLarge {
                total_bytes: MAX_BINARY_PREVIEW_BYTES + 1,
                max_bytes: MAX_BINARY_PREVIEW_BYTES,
            })
            .unwrap(),
            json!({
                "kind": "too_large",
                "totalBytes": MAX_BINARY_PREVIEW_BYTES + 1,
                "maxBytes": MAX_BINARY_PREVIEW_BYTES
            })
        );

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
    }
}
