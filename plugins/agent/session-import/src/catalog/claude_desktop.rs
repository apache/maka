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

//! Claude Desktop (`local-agent-mode-sessions`) catalog discovery and metadata
//! resolution. Session metadata lives alongside each workspace directory in
//! `<org>/<profile>/local_<uuid>.json`, while the active Claude Code JSONL
//! transcript lives under `<org>/<profile>/<short_id>/.claude/projects/<project>/<cliSessionId>.jsonl`.
use super::{Entry, Format, Key, Query, matches_query, summary};
use crate::{
    Error,
    transcript::{Timestamp, source_cwd, title},
};
use maka_capabilities::filesystem::{
    FileInfo, OpenFile, ReadDirectory, ReadError, ReadViewInput, Reader, Symlinks,
    entries::{Kind, ReadFile},
};
use serde::Deserialize;
use std::{collections::BTreeMap, io};

const METADATA_LIMIT: usize = 1024 * 1024;
const METADATA_CHUNK: usize = 256 * 1024;
const DESKTOP_ROOT: &str = "local-agent-mode-sessions";
const PROJECTS_MARKER: &str = "/.claude/projects/";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DesktopMeta {
    cli_session_id: Option<String>,
    title: Option<String>,
    cwd: Option<String>,
    user_selected_folders: Option<Vec<String>>,
    is_archived: Option<bool>,
    last_activity_at: Option<Timestamp>,
}

pub(super) fn scan(
    reader: &Reader<'_>,
    query: &Query,
    after: Option<&Key>,
    allow_direct_root: bool,
    candidates: &mut BTreeMap<Key, Entry>,
) -> Result<(), Error> {
    if !scan_root(reader, DESKTOP_ROOT, query, after, candidates)? && allow_direct_root {
        let _ = scan_root(reader, "", query, after, candidates)?;
    }
    Ok(())
}

pub(crate) async fn apply_metadata(
    view: &ReadDirectory,
    path: &str,
    session_id: &str,
    entry_title: &mut String,
    entry_cwd: &mut Option<String>,
) {
    let Some((profile_dir, session_folder)) = split_desktop_transcript_path(path) else {
        return;
    };
    let profile_dir = profile_dir.to_owned();
    let session_folder = session_folder.to_owned();
    let session_id = session_id.to_owned();
    let meta = view
        .with_reader(move |reader| {
            find_metadata_for_session(&reader, &profile_dir, &session_folder, &session_id)
        })
        .await
        .ok()
        .and_then(Result::ok)
        .flatten();
    if let Some(meta) = meta {
        apply_meta(&meta, entry_title, entry_cwd);
    } else if entry_cwd.as_deref().is_some_and(is_internal_desktop_cwd) {
        *entry_cwd = None;
    }
}

fn scan_root(
    reader: &Reader<'_>,
    base: &str,
    query: &Query,
    after: Option<&Key>,
    candidates: &mut BTreeMap<Key, Entry>,
) -> Result<bool, Error> {
    let mut org_dirs = Vec::new();
    let result = reader.visit_directory(base, Symlinks::Reject, |item| {
        if matches!(item.kind, Kind::Directory) && !skip_top_dir(&item.name) {
            org_dirs.push(join_rel(base, &item.name));
        }
        Ok::<_, Error>(())
    });
    match result {
        Ok(()) => {}
        Err(Error::Read(ReadError::Io(error)))
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound
                    | io::ErrorKind::PermissionDenied
                    | io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(false);
        }
        Err(Error::Read(ReadError::Invalid(_))) => return Ok(false),
        Err(error) => return Err(error),
    }

    for org_dir in org_dirs {
        let mut profile_dirs = Vec::new();
        let visited = reader.visit_directory(&org_dir, Symlinks::Reject, |item| {
            if matches!(item.kind, Kind::Directory) && !item.name.starts_with('.') {
                profile_dirs.push(join_rel(&org_dir, &item.name));
            }
            Ok::<_, Error>(())
        });
        if ignore_dir_error(visited)? {
            continue;
        }
        for profile_dir in profile_dirs {
            scan_profile(reader, &profile_dir, query, after, candidates)?;
        }
    }
    Ok(true)
}

fn scan_profile(
    reader: &Reader<'_>,
    profile_dir: &str,
    query: &Query,
    after: Option<&Key>,
    candidates: &mut BTreeMap<Key, Entry>,
) -> Result<(), Error> {
    let mut meta_files = Vec::new();
    let visited = reader.visit_directory(profile_dir, Symlinks::Reject, |item| {
        if matches!(item.kind, Kind::File) && parse_local_stem(&item.name).is_some() {
            meta_files.push(item.name);
        }
        Ok::<_, Error>(())
    });
    if ignore_dir_error(visited)? {
        return Ok(());
    }
    meta_files.sort();

    for filename in meta_files {
        let Some(stem) = parse_local_stem(&filename) else {
            continue;
        };
        let meta_path = join_rel(profile_dir, &filename);
        let Some(meta) = read_meta(reader, &meta_path)? else {
            continue;
        };
        let archived = meta.is_archived.unwrap_or(false);
        if archived && !query.include_archived {
            continue;
        }
        let Some(cli_session_id) = meta
            .cli_session_id
            .as_deref()
            .filter(|id| summary::safe_id(id, true))
        else {
            continue;
        };
        let Some((path, info)) = locate_transcript(reader, profile_dir, stem, cli_session_id)?
        else {
            continue;
        };
        let updated_at = info
            .modified_at
            .or_else(|| meta.last_activity_at.as_ref().and_then(Timestamp::millis));
        let key = Key {
            mtime: updated_at.unwrap_or(0),
            path: path.clone(),
        };
        if candidates.contains_key(&key)
            || after.is_some_and(|after| &key <= after)
            || (candidates.len() > query.limit
                && candidates
                    .last_key_value()
                    .is_some_and(|(last, _)| &key >= last))
        {
            continue;
        }
        let mut entry = match summary::read(reader, Format::ClaudeCode, path, archived, info) {
            Ok(Some(entry)) => entry,
            Ok(None) => continue,
            Err(Error::Read(ReadError::Io(error)))
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
                ) =>
            {
                continue;
            }
            Err(error) => return Err(error),
        };
        entry.updated_at = updated_at;
        apply_meta(&meta, &mut entry.title, &mut entry.cwd);
        if matches_query(&entry, query) {
            candidates.insert(key, entry);
            if candidates.len() > query.limit + 1 {
                candidates.pop_last();
            }
        }
    }
    Ok(())
}

fn locate_transcript(
    reader: &Reader<'_>,
    profile_dir: &str,
    stem: &str,
    cli_session_id: &str,
) -> Result<Option<(String, FileInfo)>, Error> {
    let mut folder_candidates = Vec::with_capacity(3);
    if stem.len() >= 8 && stem.is_char_boundary(8) {
        folder_candidates.push(stem[..8].to_owned());
    }
    if !folder_candidates.iter().any(|item| item == stem) {
        folder_candidates.push(stem.to_owned());
    }
    let prefixed = format!("local_{stem}");
    if !folder_candidates.iter().any(|item| item == &prefixed) {
        folder_candidates.push(prefixed);
    }

    for folder in &folder_candidates {
        let fast =
            format!("{profile_dir}/{folder}/.claude/projects/session/{cli_session_id}.jsonl");
        if let Some(info) = try_file_info(reader, &fast)? {
            return Ok(Some((fast, info)));
        }
    }

    for folder in &folder_candidates {
        let projects_dir = format!("{profile_dir}/{folder}/.claude/projects");
        let mut project_dirs = Vec::new();
        let visited = reader.visit_directory(&projects_dir, Symlinks::Reject, |item| {
            if matches!(item.kind, Kind::Directory) && item.name != "session" {
                project_dirs.push(item.name);
            }
            Ok::<_, Error>(())
        });
        if ignore_dir_error(visited)? {
            continue;
        }
        project_dirs.sort();
        for project in project_dirs {
            let candidate = format!("{projects_dir}/{project}/{cli_session_id}.jsonl");
            if let Some(info) = try_file_info(reader, &candidate)? {
                return Ok(Some((candidate, info)));
            }
        }
    }
    Ok(None)
}

fn find_metadata_for_session(
    reader: &Reader<'_>,
    profile_dir: &str,
    session_folder: &str,
    session_id: &str,
) -> Result<Option<DesktopMeta>, Error> {
    let mut matches = Vec::new();
    let visited = reader.visit_directory(profile_dir, Symlinks::Reject, |item| {
        if matches!(item.kind, Kind::File)
            && let Some(stem) = parse_local_stem(&item.name)
            && (stem.starts_with(session_folder) || format!("local_{stem}") == session_folder)
        {
            matches.push(item.name);
        }
        Ok::<_, Error>(())
    });
    if ignore_dir_error(visited)? {
        return Ok(None);
    }
    matches.sort();
    for filename in matches {
        let meta_path = join_rel(profile_dir, &filename);
        if let Some(meta) = read_meta(reader, &meta_path)?
            && meta.cli_session_id.as_deref() == Some(session_id)
        {
            return Ok(Some(meta));
        }
    }
    Ok(None)
}

fn apply_meta(meta: &DesktopMeta, entry_title: &mut String, entry_cwd: &mut Option<String>) {
    if let Some(raw_title) = meta
        .title
        .as_deref()
        .filter(|text| !text.trim().is_empty() && !crate::synthetic::instructions(text))
    {
        *entry_title = title(raw_title);
    }

    let selected_folder = meta
        .user_selected_folders
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .find_map(|folder| source_cwd(Some(folder.clone())));
    if let Some(folder) = selected_folder {
        *entry_cwd = Some(folder);
        return;
    }

    if let Some(cwd) = source_cwd(meta.cwd.clone()).filter(|cwd| !is_internal_desktop_cwd(cwd)) {
        *entry_cwd = Some(cwd);
        return;
    }

    if entry_cwd.as_deref().is_some_and(is_internal_desktop_cwd) {
        *entry_cwd = None;
    }
}

fn is_internal_desktop_cwd(path: &str) -> bool {
    let normalized = path
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_ascii_lowercase();
    normalized.contains("/local-agent-mode-sessions/")
        || normalized.ends_with("/local-agent-mode-sessions")
}

fn split_desktop_transcript_path(path: &str) -> Option<(&str, &str)> {
    let (before_claude, _) = path.rsplit_once(PROJECTS_MARKER)?;
    if before_claude.is_empty() {
        return None;
    }
    match before_claude.rsplit_once('/') {
        Some((profile_dir, session_folder)) if !session_folder.is_empty() => {
            Some((profile_dir, session_folder))
        }
        None => Some(("", before_claude)),
        _ => None,
    }
}

fn read_meta(reader: &Reader<'_>, path: &str) -> Result<Option<DesktopMeta>, Error> {
    let mut bytes = Vec::new();
    let mut offset = 0u64;
    loop {
        let remaining = METADATA_LIMIT.saturating_sub(bytes.len());
        if remaining == 0 {
            return Ok(None);
        }
        let page = match reader.read(ReadViewInput {
            file: ReadFile {
                path: path.into(),
                offset,
                limit: remaining.min(METADATA_CHUNK),
            },
            symlinks: Symlinks::Reject,
        }) {
            Ok(page) => page,
            Err(ReadError::Invalid(_)) => return Ok(None),
            Err(ReadError::Io(error))
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::PermissionDenied
                        | io::ErrorKind::UnexpectedEof
                ) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        };
        bytes.extend_from_slice(&page.bytes);
        match page.next_offset {
            Some(next) if next > offset => offset = next,
            _ => break,
        }
    }
    Ok(serde_json::from_slice(&bytes).ok())
}

fn try_file_info(reader: &Reader<'_>, path: &str) -> Result<Option<FileInfo>, Error> {
    match reader.file_info(OpenFile {
        path: path.into(),
        symlinks: Symlinks::Reject,
    }) {
        Ok(info) => Ok(Some(info)),
        Err(ReadError::Invalid(_)) => Ok(None),
        Err(ReadError::Io(error))
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound
                    | io::ErrorKind::PermissionDenied
                    | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}

fn ignore_dir_error(result: Result<(), Error>) -> Result<bool, Error> {
    match result {
        Ok(()) => Ok(false),
        Err(Error::Read(ReadError::Invalid(_))) => Ok(true),
        Err(Error::Read(ReadError::Io(error)))
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound
                    | io::ErrorKind::PermissionDenied
                    | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(true)
        }
        Err(error) => Err(error),
    }
}

fn parse_local_stem(name: &str) -> Option<&str> {
    let stem = name.strip_prefix("local_")?.strip_suffix(".json")?;
    (!stem.is_empty()
        && !matches!(stem, "." | "..")
        && !stem.contains(['/', '\\', ':'])
        && !stem.chars().any(char::is_control))
    .then_some(stem)
}

fn skip_top_dir(name: &str) -> bool {
    name.starts_with('.') || matches!(name, "projects" | "plugin-cache" | "skills-plugin")
}

fn join_rel(base: &str, name: &str) -> String {
    if base.is_empty() {
        name.to_owned()
    } else {
        format!("{base}/{name}")
    }
}
