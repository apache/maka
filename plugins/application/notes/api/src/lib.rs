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

//! Notes Host service contract and wire types.

use maka_plugin_core::{
    Schema,
    contract::{Contract, Interface, Method, MethodMode, Transport, binary_resource_type},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const IMPLEMENTATION: &str = "maka.notes.service";
pub const EXPORT: &str = "notes";

#[derive(Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "NotesConfiguration")]
pub struct Configuration {}

pub fn configuration_schema() -> Value {
    schemars::schema_for!(Configuration).into()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "NoteLinkSyntax")]
pub enum NoteLinkSyntax {
    #[default]
    Auto,
    NoteUri,
    Wikilink,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NoteLinkRef")]
pub struct NoteLinkRef {
    pub syntax: NoteLinkSyntax,
    pub target: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NoteSummary")]
pub struct NoteSummary {
    pub id: String,
    pub title: String,
    pub uri: String,
    pub status: String,
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    pub links: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub link_refs: Vec<NoteLinkRef>,
    pub revision: String,
    pub updated_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NoteDocument")]
pub struct NoteDocument {
    pub id: String,
    pub title: String,
    pub uri: String,
    pub content: String,
    pub revision: String,
    pub updated_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NoteAsset")]
pub struct NoteAsset {
    pub id: String,
    pub uri: String,
    pub mime_type: String,
    pub data_base64: String,
    pub byte_length: u64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesListInput")]
pub struct ListInput {
    #[serde(default)]
    pub query: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesListOutput")]
pub struct ListOutput {
    pub notes: Vec<NoteSummary>,
    #[serde(default)]
    pub folders: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "NotesReadMode")]
pub enum ReadMode {
    #[default]
    Full,
    Outline,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NoteOutlineHeading")]
pub struct NoteOutlineHeading {
    pub level: u8,
    pub text: String,
    pub start_line: usize,
    pub end_line: usize,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesReadInput")]
pub struct ReadInput {
    pub id: String,
    #[serde(default)]
    pub mode: ReadMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_line: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesReadOutput")]
pub struct ReadOutput {
    pub note: Option<NoteDocument>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outline: Option<Vec<NoteOutlineHeading>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_lines: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_line: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<usize>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesSearchInput")]
pub struct SearchInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<usize>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exclude_inactive: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned_first: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NoteSearchMatch")]
pub struct NoteSearchMatch {
    pub line: usize,
    pub snippet: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NoteSearchHit")]
pub struct NoteSearchHit {
    #[serde(flatten)]
    pub summary: NoteSummary,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matches: Vec<NoteSearchMatch>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesSearchOutput")]
pub struct SearchOutput {
    pub notes: Vec<NoteSearchHit>,
    #[serde(default)]
    pub folders: Vec<String>,
    pub total_matches: usize,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NoteMoveOp")]
pub struct NoteMoveOp {
    pub from: String,
    pub to: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesApplyPatchInput")]
pub struct ApplyPatchInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub moves: Vec<NoteMoveOp>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub expected_revisions: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "NotesApplyPatchChange")]
pub enum ApplyPatchChange {
    Added {
        note: NoteDocument,
    },
    Updated {
        note: NoteDocument,
    },
    Deleted {
        id: String,
    },
    #[serde(rename_all = "camelCase")]
    Moved {
        from_id: String,
        note: NoteDocument,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "NotesApplyPatchOutput")]
pub enum ApplyPatchOutput {
    Applied {
        changes: Vec<ApplyPatchChange>,
    },
    #[serde(rename_all = "camelCase")]
    Conflict {
        id: String,
        expected_revision: String,
        current: NoteDocument,
    },
    NotFound {
        id: String,
    },
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesCreateInput")]
pub struct CreateInput {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesCreateOutput")]
pub struct CreateOutput {
    pub note: NoteDocument,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesEditInput")]
pub struct EditInput {
    pub id: String,
    pub content: String,
    #[serde(default)]
    pub expected_revision: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "NotesEditOutput")]
pub enum EditOutput {
    Updated { note: NoteDocument },
    Conflict { current: NoteDocument },
    NotFound,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesPatchInput")]
pub struct PatchInput {
    pub id: String,
    pub old_string: String,
    pub new_string: String,
    #[serde(default)]
    pub replace_all: bool,
    #[serde(default)]
    pub expected_revision: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesMoveInput")]
pub struct MoveInput {
    pub id: String,
    pub target_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesMoveOutput")]
pub struct MoveOutput {
    pub note: NoteDocument,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "NotesWriteAction")]
pub enum WriteAction {
    #[default]
    Write,
    Patch,
    Move,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesWriteInput")]
pub struct WriteInput {
    #[serde(default)]
    pub action: WriteAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_string: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_string: Option<String>,
    #[serde(default)]
    pub replace_all: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "NotesWriteOutput")]
pub enum WriteOutput {
    Created { note: NoteDocument },
    Updated { note: NoteDocument },
    Patched { note: NoteDocument },
    Moved { note: NoteDocument },
    Conflict { current: NoteDocument },
    NotFound,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesCreateFolderInput")]
pub struct CreateFolderInput {
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesCreateFolderOutput")]
pub struct CreateFolderOutput {
    pub path: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesDeleteFolderInput")]
pub struct DeleteFolderInput {
    pub path: String,
    #[serde(default)]
    pub recursive: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesDeleteFolderOutput")]
pub struct DeleteFolderOutput {
    pub deleted: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesMoveFolderInput")]
pub struct MoveFolderInput {
    pub path: String,
    pub target_path: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesMovedNoteRef")]
pub struct MovedNoteRef {
    pub from_id: String,
    pub to_id: String,
    pub revision: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesMoveFolderOutput")]
pub struct MoveFolderOutput {
    pub path: String,
    pub moved_notes: Vec<MovedNoteRef>,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesDeleteInput")]
pub struct DeleteInput {
    pub id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesDeleteOutput")]
pub struct DeleteOutput {
    pub deleted: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesStoreAssetInput")]
pub struct StoreAssetInput {
    pub mime_type: String,
    pub data_base64: String,
    #[serde(default)]
    pub filename: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesImportAssetInput")]
pub struct ImportAssetInput {
    /// Local file path or file:// URI dropped by the user into a note.
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesStoreAssetOutput")]
pub struct StoreAssetOutput {
    pub id: String,
    pub uri: String,
    pub mime_type: String,
    pub byte_length: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playback_url: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesResolveAssetInput")]
pub struct ResolveAssetInput {
    pub id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesResolvedAsset")]
pub struct ResolvedAsset {
    pub id: String,
    pub uri: String,
    pub mime_type: String,
    pub byte_length: u64,
    pub playback_url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesResolveAssetOutput")]
pub struct ResolveAssetOutput {
    pub asset: Option<ResolvedAsset>,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesBeginAssetUploadInput")]
pub struct BeginAssetUploadInput {
    pub mime_type: String,
    #[serde(default)]
    pub filename: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesBeginAssetUploadOutput")]
pub struct BeginAssetUploadOutput {
    pub upload_id: String,
    pub max_chunk_bytes: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesAppendAssetChunkInput")]
pub struct AppendAssetChunkInput {
    pub upload_id: String,
    pub offset: u64,
    /// Optional base64 payload for JS/Web callers; native clients attach raw bytes in the `chunk` resource.
    #[serde(default)]
    pub data_base64: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesAppendAssetChunkOutput")]
pub struct AppendAssetChunkOutput {
    pub upload_id: String,
    pub received_bytes: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesFinishAssetUploadInput")]
pub struct FinishAssetUploadInput {
    pub upload_id: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesAbortAssetUploadInput")]
pub struct AbortAssetUploadInput {
    pub upload_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesAbortAssetUploadOutput")]
pub struct AbortAssetUploadOutput {
    pub aborted: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesReadAssetInput")]
pub struct ReadAssetInput {
    pub id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesReadAssetOutput")]
pub struct ReadAssetOutput {
    pub asset: Option<NoteAsset>,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesReadAssetChunkInput")]
pub struct ReadAssetChunkInput {
    pub id: String,
    pub offset: u64,
    #[serde(default)]
    pub length: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesReadAssetChunkOutput")]
pub struct ReadAssetChunkOutput {
    pub id: String,
    pub mime_type: String,
    pub total_bytes: u64,
    pub offset: u64,
    pub data_base64: String,
    pub eof: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesListAssetsInput")]
pub struct ListAssetsInput {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesAssetRef")]
pub struct NoteAssetRef {
    pub id: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesAssetInfo")]
pub struct NoteAssetInfo {
    pub id: String,
    pub uri: String,
    pub mime_type: String,
    pub byte_length: u64,
    pub updated_at: u64,
    pub referenced_by: Vec<NoteAssetRef>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesListAssetsOutput")]
pub struct ListAssetsOutput {
    pub assets: Vec<NoteAssetInfo>,
    pub total_bytes: u64,
    pub unreferenced_bytes: u64,
    pub unreferenced_count: u64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesDeleteAssetsInput")]
pub struct DeleteAssetsInput {
    #[serde(default)]
    pub ids: Vec<String>,
    #[serde(default)]
    pub unreferenced_only: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesDeleteAssetsOutput")]
pub struct DeleteAssetsOutput {
    pub deleted_ids: Vec<String>,
    pub reclaimed_bytes: u64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesWatchInput")]
pub struct WatchInput {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "NotesWatchEvent")]
pub enum WatchEvent {
    Changed {
        id: String,
        revision: String,
    },
    Deleted {
        id: String,
    },
    #[serde(rename_all = "camelCase")]
    Moved {
        from_id: String,
        to_id: String,
        revision: String,
    },
    #[serde(rename_all = "camelCase")]
    FolderDeleted {
        path: String,
        deleted_ids: Vec<String>,
    },
    #[serde(rename_all = "camelCase")]
    FolderMoved {
        from_path: String,
        to_path: String,
        moved_notes: Vec<MovedNoteRef>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "NoteLinkMatchKind")]
pub enum NoteLinkMatchKind {
    ExactId,
    Title,
    UniqueLeafId,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesResolveLinkInput")]
pub struct ResolveLinkInput {
    pub target: String,
    #[serde(default)]
    pub syntax: NoteLinkSyntax,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "NotesResolveLinkOutput")]
pub enum ResolveLinkOutput {
    #[serde(rename_all = "camelCase")]
    Resolved {
        note: NoteSummary,
        matched_by: NoteLinkMatchKind,
    },
    #[serde(rename_all = "camelCase")]
    Ambiguous {
        normalized_target: String,
        candidates: Vec<NoteSummary>,
        matched_by: NoteLinkMatchKind,
    },
    #[serde(rename_all = "camelCase")]
    Missing { normalized_target: String },
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesBacklinksInput")]
pub struct BacklinksInput {
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NoteBacklink")]
pub struct NoteBacklink {
    pub note: NoteSummary,
    pub matched_targets: Vec<String>,
    pub match_kind: NoteLinkMatchKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "NotesBacklinksOutput")]
pub struct BacklinksOutput {
    pub target_id: String,
    pub backlinks: Vec<NoteBacklink>,
}

fn schema<T: JsonSchema>() -> Schema {
    Value::from(schemars::schema_for!(T)).into()
}

fn method<I: JsonSchema, O: JsonSchema>(mode: MethodMode) -> Method {
    Method {
        mode,
        input: schema::<I>(),
        output: schema::<O>(),
        progress: None,
        resources: BTreeMap::new(),
    }
}

pub fn contract() -> Contract {
    let methods = BTreeMap::from([
        (
            "list".into(),
            method::<ListInput, ListOutput>(MethodMode::Query),
        ),
        (
            "search".into(),
            method::<SearchInput, SearchOutput>(MethodMode::Query),
        ),
        (
            "read".into(),
            method::<ReadInput, ReadOutput>(MethodMode::Query),
        ),
        (
            "resolveLink".into(),
            method::<ResolveLinkInput, ResolveLinkOutput>(MethodMode::Query),
        ),
        (
            "backlinks".into(),
            method::<BacklinksInput, BacklinksOutput>(MethodMode::Query),
        ),
        (
            "applyPatch".into(),
            method::<ApplyPatchInput, ApplyPatchOutput>(MethodMode::Mutation),
        ),
        (
            "readAsset".into(),
            method::<ReadAssetInput, ReadAssetOutput>(MethodMode::Query),
        ),
        (
            "readAssetChunk".into(),
            method::<ReadAssetChunkInput, ReadAssetChunkOutput>(MethodMode::Query),
        ),
        (
            "resolveAsset".into(),
            method::<ResolveAssetInput, ResolveAssetOutput>(MethodMode::Query),
        ),
        (
            "listAssets".into(),
            method::<ListAssetsInput, ListAssetsOutput>(MethodMode::Query),
        ),
        (
            "deleteAssets".into(),
            method::<DeleteAssetsInput, DeleteAssetsOutput>(MethodMode::Mutation),
        ),
        (
            "create".into(),
            method::<CreateInput, CreateOutput>(MethodMode::Mutation),
        ),
        (
            "edit".into(),
            method::<EditInput, EditOutput>(MethodMode::Mutation),
        ),
        (
            "patch".into(),
            method::<PatchInput, EditOutput>(MethodMode::Mutation),
        ),
        (
            "moveNote".into(),
            method::<MoveInput, MoveOutput>(MethodMode::Mutation),
        ),
        (
            "write".into(),
            method::<WriteInput, WriteOutput>(MethodMode::Mutation),
        ),
        (
            "createFolder".into(),
            method::<CreateFolderInput, CreateFolderOutput>(MethodMode::Mutation),
        ),
        (
            "deleteFolder".into(),
            method::<DeleteFolderInput, DeleteFolderOutput>(MethodMode::Mutation),
        ),
        (
            "moveFolder".into(),
            method::<MoveFolderInput, MoveFolderOutput>(MethodMode::Mutation),
        ),
        (
            "delete".into(),
            method::<DeleteInput, DeleteOutput>(MethodMode::Mutation),
        ),
        (
            "storeAsset".into(),
            method::<StoreAssetInput, StoreAssetOutput>(MethodMode::Mutation),
        ),
        (
            "importAsset".into(),
            method::<ImportAssetInput, StoreAssetOutput>(MethodMode::Mutation),
        ),
        (
            "beginAssetUpload".into(),
            method::<BeginAssetUploadInput, BeginAssetUploadOutput>(MethodMode::Mutation),
        ),
        (
            "appendAssetChunk".into(),
            Method {
                resources: BTreeMap::from([("chunk".into(), binary_resource_type().optional())]),
                ..method::<AppendAssetChunkInput, AppendAssetChunkOutput>(MethodMode::Mutation)
            },
        ),
        (
            "finishAssetUpload".into(),
            method::<FinishAssetUploadInput, StoreAssetOutput>(MethodMode::Mutation),
        ),
        (
            "abortAssetUpload".into(),
            method::<AbortAssetUploadInput, AbortAssetUploadOutput>(MethodMode::Mutation),
        ),
        (
            "watch".into(),
            method::<WatchInput, WatchEvent>(MethodMode::Subscription),
        ),
    ]);
    Contract {
        name: "maka.notes.Notes".into(),
        version: 1,
        transport: Transport::Remote,
        interface: Interface::Service { methods },
    }
}

pub fn native() -> maka_plugin_core::package::NativeDefinition {
    maka_plugin_core::package::NativeDefinition::new(
        IMPLEMENTATION,
        configuration_schema(),
        [(EXPORT, contract())],
    )
}
