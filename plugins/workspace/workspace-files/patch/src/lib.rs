// Portions adapted from OpenAI Codex under the Apache License 2.0.
// Copyright 2025 OpenAI. See SOURCE.md and the repository LICENSE/NOTICE.
// Maka modifications: pure preparation APIs, no filesystem/execution integration,
// restricted patch grammar and preserved line endings. SOURCE.md records
// the exact upstream files/revisions and file-specific changes.

//! Pure patch preparation. Paths carry no filesystem authority.
mod parser;
mod seek_sequence;
mod text_file;
mod update;

use std::path::PathBuf;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Error)]
pub enum PatchError {
    #[error("invalid patch: {0}")]
    InvalidPatchError(String),
    #[error("invalid hunk at line {line_number}: {message}")]
    InvalidHunkError { message: String, line_number: usize },
    #[error("{0}")]
    ComputeReplacements(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum PatchOperation {
    Add {
        path: PathBuf,
        content: String,
    },
    Delete {
        path: PathBuf,
    },
    Update {
        path: PathBuf,
        chunks: Vec<UpdateChunk>,
    },
}

/// Parsed by this crate; opaque fields keep replacement indices trustworthy.
#[derive(Debug, Clone, PartialEq)]
pub struct UpdateChunk {
    change_context: Option<String>,
    old_lines: Vec<String>,
    new_lines: Vec<String>,
    context_line_indices: Vec<(usize, usize)>,
    is_end_of_file: bool,
}

impl UpdateChunk {
    fn push_context_line(&mut self, line: String) {
        self.context_line_indices
            .push((self.old_lines.len(), self.new_lines.len()));
        self.old_lines.push(line.clone());
        self.new_lines.push(line);
    }
}

/// Parse the client-executed Codex envelope. Move, shell wrappers, environment
/// directives, empty patches and empty updates are unsupported. Operations retain source
/// order; callers must independently authorize and settle each mutation.
pub fn parse_patch(patch: &str) -> Result<Vec<PatchOperation>, PatchError> {
    let lines: Vec<_> = patch.trim().lines().collect();
    if lines.len() < 2
        || lines[0].trim() != "*** Begin Patch"
        || lines.last().map(|line| line.trim()) != Some("*** End Patch")
    {
        return Err(PatchError::InvalidPatchError(
            "expected Begin Patch / End Patch envelope".into(),
        ));
    }
    let mut remaining = &lines[1..lines.len() - 1];
    let mut line_number = 2;
    let mut operations = Vec::new();
    while !remaining.is_empty() {
        let (operation, consumed) = parser::parse_one_hunk(remaining, line_number)?;
        let path = match &operation {
            PatchOperation::Add { path, .. }
            | PatchOperation::Delete { path }
            | PatchOperation::Update { path, .. } => path,
        };
        if path.as_os_str().is_empty() || path.to_string_lossy().contains('\0') {
            return Err(PatchError::InvalidPatchError(
                "invalid empty or NUL path".into(),
            ));
        }
        operations.push(operation);
        line_number += consumed;
        remaining = &remaining[consumed..];
    }
    if operations.is_empty() {
        return Err(PatchError::InvalidPatchError(
            "patch has no operations".into(),
        ));
    }
    Ok(operations)
}

/// Apply fuzzy chunks to a snapshot, preserving original context and mixed
/// line endings. Insertions use the first source line ending (LF if absent).
/// A leading UTF-8 BOM is preserved outside the lines unless the patch
/// explicitly matches it. Updates give an unterminated final line a line ending.
/// Matching retains upstream's multiple search passes and nonlinear worst case.
pub fn apply_update(source: &str, chunks: &[UpdateChunk]) -> Result<String, PatchError> {
    if chunks.is_empty() {
        return Err(PatchError::InvalidPatchError("empty update".into()));
    }
    let matches_bom = chunks
        .iter()
        .find_map(|chunk| {
            chunk
                .change_context
                .as_ref()
                .or_else(|| chunk.old_lines.first())
        })
        .is_some_and(|line| line.trim_start().starts_with(text_file::BOM));
    let mut source_file = text_file::SourceFile::parse(source, matches_bom);
    let lines = source_file.line_texts();
    let replacements = update::compute_replacements(&lines, "snapshot", chunks)?;
    let mut previous_end = 0usize;
    for (start, length, _) in &replacements {
        if *start < previous_end || start.saturating_add(*length) > lines.len() {
            return Err(PatchError::ComputeReplacements(
                "overlapping replacements".into(),
            ));
        }
        previous_end = start + length;
    }
    source_file.apply_replacements(&replacements);
    Ok(source_file.into_contents())
}
