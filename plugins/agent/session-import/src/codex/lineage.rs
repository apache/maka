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

//! A reverted Codex thread is spread over several rollouts. Codex never rewrites one: a revert
//! starts `rollout-<time>-<thread>_<rollout>.jsonl`, whose `history_base` names the rollout it
//! continues and the byte where the kept history ends. What follows that byte was reverted.
use crate::{
    Error, Fingerprint,
    jsonl::{self, Framing, Input, Lines},
};
use maka_capabilities::filesystem::{
    OpenFile, PinnedFile, ReadDirectory, ReadError, Reader, Symlinks, entries::Kind,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, io};
use uuid::Uuid;

const HEAD_BYTES: u64 = 1024 * 1024;

/// The rollouts that hold one thread, read as if they were a single file.
#[derive(Clone)]
pub struct Lineage {
    /// Oldest first. They are opened one at a time, because a view may hold only a few files.
    earlier: Vec<Earlier>,
    current: PinnedFile,
}
#[derive(Clone)]
struct Earlier {
    directory: ReadDirectory,
    path: String,
    /// Where the kept history ends, in decompressed bytes.
    end: u64,
}
impl From<&PinnedFile> for Lineage {
    fn from(file: &PinnedFile) -> Self {
        Self {
            earlier: Vec::new(),
            current: file.clone(),
        }
    }
}

#[derive(Deserialize)]
struct Head {
    #[serde(rename = "type")]
    kind: String,
    payload: HeadMeta,
}
#[derive(Deserialize)]
struct HeadMeta {
    id: Option<String>,
    session_id: Option<String>,
    history_base: Option<HistoryBase>,
}
#[derive(Deserialize)]
struct HistoryBase {
    /// A rollout, which has the id of its thread only if it opened the thread.
    thread_id: String,
    end_byte_offset: u64,
}

impl Lineage {
    pub(crate) async fn resolve(
        directory: &ReadDirectory,
        file: &PinnedFile,
        path: &str,
        thread: &str,
    ) -> Result<Self, Error> {
        let mut lineage = Self::from(file);
        // The base of an opening rollout is in the thread it was forked from, not in this one.
        if opens(path, thread) || rollout_id(path, thread).is_none() {
            return Ok(lineage);
        }
        let paths = directory.with_reader(|reader| paths(&reader)).await??;
        let mut visited = vec![path.to_owned()];
        let mut base = history_base(file, thread).await?;
        while let Some(HistoryBase {
            thread_id: rollout,
            end_byte_offset: end,
        }) = base
        {
            let path = paths
                .iter()
                .find(|path| names_rollout(path, &rollout))
                .ok_or(Error::Invalid("Codex history base is missing"))?;
            // A fork reverted to a point before it began. The rest belongs to its parent.
            if rollout_id(path, thread) != Some(rollout.as_str()) {
                break;
            }
            if visited.contains(path) {
                return Err(Error::Invalid("Codex history bases form a loop"));
            }
            visited.push(path.clone());
            let earlier = Earlier {
                directory: directory.clone(),
                path: path.clone(),
                end,
            };
            let file = earlier.open().await?;
            let next = history_base(&file, thread).await;
            file.close().await?;
            base = next?.filter(|_| !opens(path, thread));
            lineage.earlier.push(earlier);
        }
        lineage.earlier.reverse();
        Ok(lineage)
    }

    /// Line numbers continue from one rollout to the next, so ids made from them stay unique.
    pub(crate) async fn scan<S: Send + 'static>(
        &self,
        mut state: S,
        accept: impl Fn(&mut S, Vec<u8>, u64, bool) -> Result<bool, Error> + Copy + Send + 'static,
    ) -> Result<(S, Fingerprint), Error> {
        let mut lines = Lines::default();
        let mut bytes = 0;
        let mut digests = Vec::new();
        for earlier in &self.earlier {
            let file = earlier.open().await?;
            bytes += file.info().length;
            let end = earlier.end;
            let result = file
                .with_reader(move |reader| {
                    Ok((|| {
                        let (digest, _) = lines.read(
                            Input::Pinned(reader),
                            Framing::AutoZstd,
                            Some(end),
                            |line, number| accept(&mut state, line, number, false).map(drop),
                        )?;
                        Ok::<_, Error>((state, lines, digest))
                    })())
                })
                .await;
            file.close().await?;
            let digest;
            (state, lines, digest) = result??;
            digests.push(digest);
        }
        bytes += self.current.info().length;
        let (state, incomplete_tail, digest) = self
            .current
            .with_reader(move |reader| {
                Ok((|| {
                    let (digest, _) = lines.read(
                        Input::Pinned(reader),
                        Framing::AutoZstd,
                        None,
                        |line, number| accept(&mut state, line, number, false).map(drop),
                    )?;
                    let incomplete_tail = match lines.unfinished() {
                        Some((line, number)) => accept(&mut state, line, number, true)?,
                        None => false,
                    };
                    Ok::<_, Error>((state, incomplete_tail, digest))
                })())
            })
            .await??;
        let digest = if digests.is_empty() {
            digest
        } else {
            digests.push(digest);
            digests.into_iter().fold(Sha256::new(), |all, digest| {
                all.chain_update(digest.finalize())
            })
        };
        Ok((
            state,
            Fingerprint {
                bytes,
                sha256: hex::encode(digest.finalize()),
                incomplete_tail,
            },
        ))
    }
}
impl Earlier {
    async fn open(&self) -> Result<PinnedFile, Error> {
        Ok(self
            .directory
            .open_file(OpenFile {
                path: self.path.clone(),
                symlinks: Symlinks::Reject,
            })
            .await?)
    }
}

/// A file name does not prove what a rollout holds, so its first record must name the thread.
async fn history_base(file: &PinnedFile, thread: &str) -> Result<Option<HistoryBase>, Error> {
    let line = file
        .with_reader(|reader| Ok(jsonl::first_line(reader, HEAD_BYTES)))
        .await??;
    parse_history_base(&line, thread)
}
fn parse_history_base(line: &[u8], thread: &str) -> Result<Option<HistoryBase>, Error> {
    let head: Head =
        serde_json::from_slice(line).map_err(|source| Error::Decode { line: 1, source })?;
    let meta = head.payload;
    if head.kind != "session_meta" || meta.id.or(meta.session_id).as_deref() != Some(thread) {
        return Err(Error::Invalid(
            "Codex session metadata differs from selected session",
        ));
    }
    Ok(meta.history_base)
}

fn stem(path: &str) -> Option<&str> {
    let name = path.rsplit('/').next()?;
    name.strip_suffix(".jsonl.zst")
        .or_else(|| name.strip_suffix(".jsonl"))
}
/// `rollout-<time>-<thread>` and the rollout id that a revert adds.
fn split_revert(stem: &str) -> Option<(&str, &str)> {
    stem.rsplit_once('_')
        .filter(|(_, rollout)| rollout.len() == 36 && Uuid::try_parse(rollout).is_ok())
}
/// The stem of `path` without the rollout id that a revert adds.
fn opening_stem(path: &str) -> Option<&str> {
    let stem = stem(path)?;
    Some(split_revert(stem).map_or(stem, |(opening, _)| opening))
}
fn opens(path: &str, thread: &str) -> bool {
    stem(path).is_some_and(|stem| stem.ends_with(&format!("-{thread}")))
}
/// The id of the rollout at `path`, if its name says that it belongs to `thread`.
pub(crate) fn rollout_id<'a>(path: &'a str, thread: &'a str) -> Option<&'a str> {
    if opens(path, thread) {
        return Some(thread);
    }
    let (opening, rollout) = split_revert(stem(path)?)?;
    opening.ends_with(&format!("-{thread}")).then_some(rollout)
}
fn names_rollout(path: &str, rollout: &str) -> bool {
    stem(path).is_some_and(|stem| {
        stem.strip_suffix(rollout)
            .is_some_and(|rest| rest.ends_with(['-', '_']))
    })
}

fn paths(reader: &Reader<'_>) -> Result<Vec<String>, Error> {
    let mut found = Vec::new();
    let mut directories = vec!["sessions".to_owned(), "archived_sessions".to_owned()];
    while let Some(directory) = directories.pop() {
        let result = reader.visit_directory(&directory, Symlinks::Reject, |item| {
            let path = format!("{directory}/{}", item.name);
            match item.kind {
                Kind::Directory => directories.push(path),
                Kind::File if stem(&path).is_some() => found.push(path),
                _ => {}
            }
            Ok::<_, Error>(())
        });
        match result {
            Err(Error::Read(ReadError::Io(error))) if error.kind() == io::ErrorKind::NotFound => {}
            result => result?,
        }
    }
    Ok(found)
}

/// Reverted threads by id, so that a scan of the files lists each of them once.
#[derive(Default)]
pub(crate) struct Reverted(BTreeMap<String, Rollouts>);
#[derive(Default)]
pub(crate) struct Rollouts {
    paths: Vec<String>,
    latest: String,
}
impl Rollouts {
    /// Visits the kept part of each rollout, newest first. `visit` gets a path and where that part
    /// ends, and returns the first line of the file.
    pub fn visit_kept(
        &self,
        thread: &str,
        mut visit: impl FnMut(&str, Option<u64>) -> Option<Vec<u8>>,
    ) {
        let mut next = Some((self.latest.as_str(), None));
        // Bases that form a loop would never end.
        for _ in 0..=self.paths.len() {
            let Some((path, end)) = next else { return };
            let Some(line) = visit(path, end) else { return };
            // As in `Lineage::resolve`, the base of an opening rollout is in another thread.
            let base = parse_history_base(&line, thread)
                .ok()
                .flatten()
                .filter(|_| !opens(path, thread));
            next = base.and_then(|base| {
                let path = self
                    .paths
                    .iter()
                    .find(|path| rollout_id(path, thread) == Some(base.thread_id.as_str()))?;
                Some((path.as_str(), Some(base.end_byte_offset)))
            });
        }
    }
}
impl Reverted {
    pub fn find(reader: &Reader<'_>) -> Result<Self, Error> {
        let paths = paths(reader)?;
        let mut threads = BTreeMap::<String, Rollouts>::new();
        for path in &paths {
            if let Some((opening, _)) = stem(path).and_then(split_revert)
                && let Some(thread) = named_thread(opening)
            {
                let rollouts = threads.entry(thread.to_owned()).or_default();
                // The time in the name sorts the rollouts of a thread.
                if name(&rollouts.latest) < name(path) {
                    rollouts.latest = path.clone();
                }
            }
        }
        for path in paths {
            if let Some(rollouts) = opening_stem(&path)
                .and_then(named_thread)
                .and_then(|thread| threads.get_mut(thread))
            {
                rollouts.paths.push(path);
            }
        }
        Ok(Self(threads))
    }
    /// The reverted thread that `path` belongs to, and whether `path` is where it continues.
    pub fn get(&self, path: &str) -> Option<(&Rollouts, bool)> {
        let rollouts = self.0.get(named_thread(opening_stem(path)?)?)?;
        Some((rollouts, rollouts.latest == path))
    }
}
fn name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}
fn named_thread(stem: &str) -> Option<&str> {
    let (time, thread) = stem
        .strip_prefix("rollout-")?
        .split_at_checked("0000-00-00T00-00-00".len())?;
    time.as_bytes()
        .iter()
        .zip(b"0000-00-00T00-00-00")
        .all(|(byte, shape)| {
            if *shape == b'0' {
                byte.is_ascii_digit()
            } else {
                byte == shape
            }
        })
        .then_some(thread)?
        .strip_prefix('-')
}
