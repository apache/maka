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

use super::*;
use std::{collections::BTreeSet, io::Read, path::PathBuf};

/// Neither variant asserts an OS-enforced point-in-time filesystem snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceConsistency {
    CallerConfirmedQuiescent,
    Unverified,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceCapture {
    pub root: PathBuf,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_git: bool,
    pub consistency: WorkspaceConsistency,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceSnapshot {
    pub consistency: WorkspaceConsistency,
    /// Path inventory; file bodies are separately verified immutable objects.
    pub inventory: ObjectRef,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkspaceEntry {
    Directory {
        path: String,
    },
    File {
        path: String,
        object: ObjectRef,
        executable: bool,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Inventory {
    pub(crate) entries: Vec<WorkspaceEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) git: Option<GitSnapshot>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GitSnapshot {
    pub head: ObjectRef,
    pub refs: ObjectRef,
    pub index: ObjectRef,
    pub config: ObjectRef,
    pub packs: Vec<GitPack>,
    pub staged: Option<GitPack>,
}

pub(crate) const MAX_HISTORY_PACKS: usize = 32;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GitPack {
    pub pack_id: String,
    pub pack: ObjectRef,
    pub pack_index: ObjectRef,
}

pub(crate) fn remote_url(value: &str) -> Option<String> {
    if let Some(scp) = value.strip_prefix("git@") {
        // Converting scp syntax to an absolute URL changes SSH home-relative paths.
        let (host, path) = scp.split_once(':')?;
        if host.is_empty()
            || host.starts_with('-')
            || path.is_empty()
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            || !path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
        {
            return None;
        }
        return Some(value.to_owned());
    }
    let mut url = url::Url::parse(value).ok()?;
    if !matches!(url.scheme(), "https" | "ssh") || url.host_str()?.starts_with('-') {
        return None;
    }
    url.set_password(None).ok()?;
    if url.scheme() == "https" {
        url.set_username("").ok()?;
    } else if !matches!(url.username(), "" | "git") {
        return None;
    }
    url.set_query(None);
    url.set_fragment(None);
    let address = url.to_string();
    address
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b":@/._-".contains(&b))
        .then_some(address)
}

pub(crate) fn remote_name(name: &str) -> bool {
    !name.starts_with('-')
        && name.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && !part.ends_with('.')
                && !part.ends_with(".lock")
                && !part.contains("..")
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
}

pub(crate) const CONFIG_LIMIT: u64 = 1024 * 1024;

// Validate the stored bytes independently of the current writer's formatting.
// A Git config from a portable archive can otherwise run commands on first use.
pub(crate) fn validate_config(mut file: impl Read) -> Result<(), StoreError> {
    let mut text = String::new();
    file.by_ref()
        .take(CONFIG_LIMIT + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > CONFIG_LIMIT || text.contains(['\r', '\0', '\\']) {
        return Err(invalid("invalid checkpoint Git config"));
    }
    let mut remote = None;
    let mut lines = text.lines().map(|line| line.trim_matches([' ', '\t']));
    if lines.next() != Some("[core]") {
        return Err(invalid("missing checkpoint Git core settings"));
    }
    for line in lines {
        if let Some(name) = line
            .strip_prefix("[remote \"")
            .and_then(|s| s.strip_suffix("\"]"))
        {
            if !remote_name(name) {
                return Err(invalid("invalid checkpoint Git remote name"));
            }
            remote = Some(name);
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| invalid("invalid checkpoint Git setting"))?;
        let value = value.trim_matches([' ', '\t']);
        let valid = match (remote, key.trim_end_matches([' ', '\t'])) {
            (None, "repositoryformatversion") => value == "0",
            (None, "bare") => value == "false",
            (None, "filemode") => matches!(value, "true" | "false"),
            (None, "autocrlf") => matches!(value, "true" | "false" | "input"),
            (None, "eol") => matches!(value, "crlf" | "lf" | "native"),
            (Some(_), "url") => remote_url(value).as_deref() == Some(value),
            (Some(name), "fetch") => value == format!("+refs/heads/*:refs/remotes/{name}/*"),
            _ => false,
        };
        if !valid {
            return Err(invalid("unsafe checkpoint Git setting"));
        }
    }
    Ok(())
}

impl GitSnapshot {
    fn expand(self, entries: &mut Vec<WorkspaceEntry>) -> Result<(), StoreError> {
        if self.packs.is_empty()
            || self.packs.len() > MAX_HISTORY_PACKS
            || self.config.bytes > CONFIG_LIMIT
        {
            return Err(invalid("invalid checkpoint Git inventory"));
        }
        for path in [".git", ".git/refs", ".git/objects", ".git/objects/pack"] {
            entries.push(WorkspaceEntry::Directory { path: path.into() });
        }
        let mut push = |path: String, object| {
            entries.push(WorkspaceEntry::File {
                path: format!(".git/{path}"),
                object,
                executable: false,
            })
        };
        push("HEAD".into(), self.head);
        push("packed-refs".into(), self.refs);
        push("config".into(), self.config);
        push("index".into(), self.index);
        for pack in self.packs.into_iter().chain(self.staged) {
            if pack.pack_id.len() != 40 || !pack.pack_id.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(invalid("invalid checkpoint Git pack"));
            }
            let path = format!("objects/pack/pack-{}", pack.pack_id);
            push(format!("{path}.pack"), pack.pack);
            push(format!("{path}.idx"), pack.pack_index);
        }
        Ok(())
    }
}

pub(crate) fn relative(path: &str) -> Result<(), StoreError> {
    if path.is_empty()
        || path.len() > 4096
        || path.contains('\\')
        || path.contains(':')
        || path.chars().any(char::is_control)
        || path
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == ".." || p.ends_with(['.', ' ']))
    {
        return Err(invalid("nonportable checkpoint workspace path"));
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(crate) enum InventoryUse {
    Verify,
    Workspace { include_git: bool },
}
impl InventoryUse {
    pub(crate) fn check(self, has_git: bool) -> Result<(), StoreError> {
        match self {
            Self::Workspace { include_git: false } if has_git => {
                Err(StoreError::CheckpointGitNotRequested)
            }
            Self::Workspace { include_git: true } if !has_git => {
                Err(StoreError::CheckpointGitMissing)
            }
            _ => Ok(()),
        }
    }
}

pub(crate) fn read_inventory(
    source: impl Read,
    usage: InventoryUse,
) -> Result<Vec<WorkspaceEntry>, StoreError> {
    let mut inventory: Inventory = serde_json::from_reader(source)?;
    usage.check(inventory.git.is_some())?;
    let ordinary = inventory.entries.len();
    if let Some(git) = inventory.git {
        git.expand(&mut inventory.entries)?;
    }
    let mut paths = BTreeSet::new();
    let mut directories = BTreeSet::new();
    let mut total = 0u64;
    for (i, entry) in inventory.entries.iter().enumerate() {
        let path = match entry {
            WorkspaceEntry::Directory { path } | WorkspaceEntry::File { path, .. } => path,
        };
        relative(path)?;
        if i < ordinary
            && path
                .split('/')
                .any(|part| part.eq_ignore_ascii_case(".git"))
        {
            return Err(invalid("unexpected checkpoint Git metadata"));
        }
        // Reject case aliases even when the publishing filesystem happens to allow them.
        if !paths.insert(path.to_lowercase()) {
            return Err(invalid("checkpoint workspace path collision"));
        }
        if let Some((parent, _)) = path.rsplit_once('/')
            && !directories.contains(parent)
        {
            return Err(invalid("checkpoint workspace parent missing"));
        }
        match entry {
            WorkspaceEntry::Directory { path } => {
                directories.insert(path.as_str());
            }
            WorkspaceEntry::File { object, .. } => {
                total = total
                    .checked_add(object.bytes)
                    .ok_or_else(|| invalid("checkpoint workspace size overflow"))?;
            }
        }
    }
    Ok(inventory.entries)
}
