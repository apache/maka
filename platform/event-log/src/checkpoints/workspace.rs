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
    pub pack_id: String,
    pub pack: ObjectRef,
    pub pack_index: ObjectRef,
    pub remotes: std::collections::BTreeMap<String, String>,
}

pub(crate) fn remote_url(value: &str) -> Option<String> {
    if let Some(scp) = value.strip_prefix("git@") {
        // A relative scp path is relative to the SSH home, not the filesystem root.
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

pub(crate) fn git_config(
    remotes: &std::collections::BTreeMap<String, String>,
) -> Result<String, StoreError> {
    let mut config =
        String::from("[core]\n\trepositoryformatversion = 0\n\tbare = false\n\tfilemode = true\n");
    for (name, url) in remotes {
        if name.is_empty()
            || name.starts_with(['-', '.'])
            || name.ends_with(['.', '/'])
            || name.ends_with(".lock")
            || name.contains("..")
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            || remote_url(url).as_ref() != Some(url)
        {
            return Err(invalid("invalid checkpoint Git remote"));
        }
        config.push_str(&format!(
            "[remote \"{name}\"]\n\turl = {url}\n\tfetch = +refs/heads/*:refs/remotes/{name}/*\n"
        ));
    }
    Ok(config)
}

impl GitSnapshot {
    fn expand(self, entries: &mut Vec<WorkspaceEntry>) -> Result<(), StoreError> {
        use sha2::{Digest, Sha256};
        if self.pack_id.len() != 40 || !self.pack_id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid("invalid checkpoint Git pack"));
        }
        let config = git_config(&self.remotes)?;
        let config = ObjectRef {
            digest: hex::encode(Sha256::digest(config.as_bytes())),
            bytes: config.len() as u64,
        };
        for path in [".git", ".git/refs", ".git/objects", ".git/objects/pack"] {
            entries.push(WorkspaceEntry::Directory { path: path.into() });
        }
        let pack = format!("objects/pack/pack-{}", self.pack_id);
        for (path, object) in [
            ("HEAD".into(), self.head),
            ("packed-refs".into(), self.refs),
            ("config".into(), config),
            ("index".into(), self.index),
            (format!("{pack}.pack"), self.pack),
            (format!("{pack}.idx"), self.pack_index),
        ] {
            entries.push(WorkspaceEntry::File {
                path: format!(".git/{path}"),
                object,
                executable: false,
            });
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

pub(crate) fn read_inventory(source: impl Read) -> Result<Vec<WorkspaceEntry>, StoreError> {
    read_inventory_with_git(source, true)
}

pub(crate) fn read_inventory_with_git(
    source: impl Read,
    include_git: bool,
) -> Result<Vec<WorkspaceEntry>, StoreError> {
    let mut inventory: Inventory = serde_json::from_reader(source)?;
    if inventory.git.is_some() && !include_git {
        return Err(StoreError::CheckpointGitNotRequested);
    }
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
