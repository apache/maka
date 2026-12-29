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

//! Bounded directory capture. Caller attestations never become filesystem fencing.
mod git;
use super::*;
use crate::checkpoints::workspace::{Inventory, relative};
pub(crate) use crate::checkpoints::workspace::{InventoryUse, read_inventory, validate_config};
use crate::checkpoints::{WorkspaceCapture, WorkspaceEntry, WorkspaceSnapshot};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Write},
    path::Path,
};

fn excluded(name: &str) -> bool {
    name.eq_ignore_ascii_case(".git")
        || matches!(
            name,
            "node_modules" | ".DS_Store" | "__pycache__" | ".cache"
        )
}

fn secret(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name == ".env"
        || name.starts_with(".env.")
            && !matches!(
                name.as_str(),
                ".env.example" | ".env.sample" | ".env.template"
            )
        || matches!(
            name.as_str(),
            ".ssh" | ".aws" | ".gnupg" | "credentials.json" | "id_rsa" | "id_ed25519"
        )
}

fn stamp(meta: &cap_std::fs::Metadata) -> Result<String, StoreError> {
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt;
        Ok(format!(
            "{}:{}:{}:{}:{}:{}:{:?}",
            meta.dev(),
            meta.ino(),
            meta.len(),
            meta.mode(),
            meta.ctime(),
            meta.ctime_nsec(),
            meta.modified()?
        ))
    }
    #[cfg(not(unix))]
    {
        Ok(format!(
            "{}:{:?}:{:?}",
            meta.len(),
            meta.file_type(),
            meta.modified()?
        ))
    }
}

fn reject_nested(dir: &Dir) -> Result<(), StoreError> {
    match dir.symlink_metadata(".git") {
        Ok(_) => Err(invalid("nested checkpoint Git repository")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn scan(
    dir: &Dir,
    root: &Path,
    git: Option<&git::Capture>,
) -> Result<BTreeMap<String, String>, StoreError> {
    // The repository controls what belongs to its workspace. The capability
    // handle is still used to open every selected path without following links.
    let walk = ignore::WalkBuilder::new(root)
        .hidden(false)
        .parents(false)
        .git_global(false)
        .require_git(false)
        .follow_links(false)
        .filter_entry(|entry| {
            entry.depth() == 0
                || entry
                    .file_name()
                    .to_str()
                    .is_none_or(|name| !excluded(name) && !secret(name))
        })
        .build();
    let mut output = BTreeMap::new();
    let mut folded = BTreeSet::new();
    for entry in walk {
        let entry =
            entry.map_err(|error| invalid(format!("checkpoint workspace scan: {error}")))?;
        if let Some(error) = entry.error() {
            return Err(invalid(format!(
                "checkpoint workspace ignore rules: {error}"
            )));
        }
        if entry.depth() == 0 {
            continue;
        }
        let path = entry
            .path()
            .strip_prefix(root)
            .map_err(|_| invalid("checkpoint workspace path escaped root"))?
            .to_str()
            .ok_or_else(|| invalid("non-UTF8 checkpoint workspace path"))?;
        relative(path)?;
        if !folded.insert(path.to_lowercase()) {
            return Err(invalid("checkpoint workspace path collision"));
        }
        let (parent, name) = parent(dir, path)?;
        let metadata = parent.symlink_metadata(&name)?;
        if !metadata.is_dir() && !metadata.is_file() {
            return Err(invalid(
                "checkpoint workspace links and special files are unsupported",
            ));
        }
        if metadata.is_dir() && git.is_some() {
            reject_nested(&parent.open_dir_nofollow(&name)?)?;
        }
        output.insert(path.to_owned(), stamp(&metadata)?);
    }
    if let Some(git) = git {
        // An ignore pattern can match a tracked file. Omitting it would manufacture a deletion.
        for file in &git.tracked {
            if output.contains_key(file) {
                continue;
            }
            let mut current = dir.try_clone()?;
            let mut prefix = String::new();
            let mut pending = Vec::new();
            for part in file.split('/') {
                if !prefix.is_empty() {
                    prefix.push('/');
                }
                prefix.push_str(part);
                let meta = match current.symlink_metadata(part) {
                    Ok(meta) => meta,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                    Err(e) => return Err(e.into()),
                };
                if !meta.is_file() && !meta.is_dir() {
                    return Err(invalid("unsupported tracked checkpoint file"));
                }
                if !output.contains_key(&prefix) {
                    pending.push((prefix.clone(), stamp(&meta)?));
                }
                if meta.is_dir() {
                    current = current.open_dir_nofollow(part)?;
                    reject_nested(&current)?;
                }
                if prefix == *file || !meta.is_dir() {
                    for (path, stamp) in pending {
                        if !folded.insert(path.to_lowercase()) {
                            return Err(invalid("checkpoint workspace path collision"));
                        }
                        output.insert(path, stamp);
                    }
                    break;
                }
            }
        }
    }
    Ok(output)
}

fn parent(dir: &Dir, path: &str) -> Result<(Dir, String), StoreError> {
    relative(path)?;
    let mut parts = path.split('/').collect::<Vec<_>>();
    let name = parts.pop().unwrap().to_owned();
    let mut current = dir.try_clone()?;
    for part in parts {
        current = current.open_dir_nofollow(part)?;
    }
    Ok((current, name))
}

pub(super) fn validate_alias(directory: &Dir, path: &Path) -> Result<(), StoreError> {
    use cap_fs_ext::MetadataExt;
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(invalid(
            "workspace locator no longer names its original directory",
        ));
    }
    #[cfg(unix)]
    let named = (metadata.dev(), metadata.ino());
    #[cfg(windows)]
    let named = {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let metadata = cap_std::fs::File::from_std(file).metadata()?;
        (metadata.dev(), metadata.ino())
    };
    let held = directory.dir_metadata()?;
    if named != (held.dev(), held.ino()) {
        return Err(invalid(
            "workspace locator no longer names its original directory",
        ));
    }
    Ok(())
}

pub(super) fn capture(
    objects: &Objects,
    request: &Request,
    source: &WorkspaceCapture,
    dir: &Dir,
    base: Option<&Head>,
    cancel: &CancellationToken,
) -> Result<WorkspaceSnapshot, StoreError> {
    if !source.root.is_absolute() {
        return Err(invalid("invalid checkpoint workspace binding"));
    }
    let source_path = std::fs::canonicalize(&source.root)?;
    let root_path = objects.owner.canonical_path();
    if source_path.starts_with(root_path) || root_path.starts_with(&source_path) {
        return Err(invalid("checkpoint workspace overlaps state root"));
    }
    if let Some(objects) = objects.storage().local_directory()
        && (source_path.starts_with(objects) || objects.starts_with(&source_path))
    {
        return Err(invalid("checkpoint workspace overlaps its object store"));
    }
    validate_alias(dir, &source_path)?;
    let before_root = stamp(&dir.dir_metadata()?)?;
    let git = source
        .include_git
        .then(|| git::Capture::open(dir, &source_path, objects.staging(request, "git")?, cancel))
        .transpose()?;
    let before = scan(dir, &source_path, git.as_ref())?;
    let repository = git
        .as_ref()
        .map(|capture| capture.publish(&source_path, objects, base))
        .transpose()?;
    let mut entries = Vec::new();
    for (path, expected) in &before {
        if cancel.is_cancelled() {
            return Err(invalid("checkpoint capture cancelled"));
        }
        objects.owner.validate_current()?;
        let (parent, name) = parent(dir, path)?;
        let metadata = parent.symlink_metadata(&name)?;
        if stamp(&metadata)? != *expected {
            return Err(invalid("checkpoint workspace changed during capture"));
        }
        if metadata.is_dir() {
            entries.push(WorkspaceEntry::Directory { path: path.clone() });
            continue;
        }
        let mut options = OpenOptions::new();
        options.read(true).follow(FollowSymlinks::No);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK);
        }
        let mut file = parent.open_with(&name, &options)?;
        if !file.metadata()?.is_file() || stamp(&file.metadata()?)? != *expected {
            return Err(invalid("checkpoint workspace file changed"));
        }
        use sha2::{Digest, Sha256};
        let mut buffer = [0u8; 65536];
        let object = if metadata.len() <= buffer.len() as u64 {
            let mut copied = 0usize;
            loop {
                let n = file.read(&mut buffer[copied..])?;
                if n == 0 {
                    break;
                }
                copied += n;
                if copied as u64 > metadata.len() || copied == buffer.len() {
                    if copied as u64 > metadata.len() {
                        return Err(invalid("checkpoint workspace size limit or source change"));
                    }
                    break;
                }
            }
            let extra = if copied == buffer.len() {
                let mut probe = [0u8; 1];
                file.read(&mut probe)?
            } else {
                0
            };
            if extra != 0
                || copied as u64 != metadata.len()
                || stamp(&file.metadata()?)? != *expected
                || stamp(&parent.symlink_metadata(&name)?)? != *expected
            {
                return Err(invalid("checkpoint workspace changed during capture"));
            }
            let object = ObjectRef {
                digest: hex::encode(Sha256::digest(&buffer[..copied])),
                bytes: copied as u64,
            };
            if !objects.has(&object)? {
                let mut staged = objects.create(request, "workspace-file")?;
                staged.write_all(&buffer[..copied])?;
                staged.sync_all()?;
                drop(staged);
                let staging = objects.staging(request, "workspace-file")?;
                objects.link_staged(&staging, &object)?;
                std::fs::remove_file(staging)?;
            }
            object
        } else {
            let mut staged = objects.create(request, "workspace-file")?;
            let mut hash = Sha256::new();
            let mut copied = 0u64;
            loop {
                let n = file.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                copied += n as u64;
                if copied > metadata.len() {
                    return Err(invalid("checkpoint workspace size limit or source change"));
                }
                hash.update(&buffer[..n]);
                staged.write_all(&buffer[..n])?;
            }
            if copied != metadata.len()
                || stamp(&file.metadata()?)? != *expected
                || stamp(&parent.symlink_metadata(&name)?)? != *expected
            {
                return Err(invalid("checkpoint workspace changed during capture"));
            }
            let object = ObjectRef {
                digest: hex::encode(hash.finalize()),
                bytes: copied,
            };
            let staging = objects.staging(request, "workspace-file")?;
            if objects.has(&object)? {
                drop(staged);
                std::fs::remove_file(staging)?;
            } else {
                staged.sync_all()?;
                drop(staged);
                objects.link_staged(&staging, &object)?;
                std::fs::remove_file(staging)?;
            }
            object
        };
        #[cfg(unix)]
        let executable = {
            use cap_std::fs::MetadataExt;
            metadata.mode() & 0o111 != 0
        };
        #[cfg(not(unix))]
        let executable = false;
        entries.push(WorkspaceEntry::File {
            path: path.clone(),
            object,
            executable,
        });
    }
    let after = scan(dir, &source_path, git.as_ref())?;
    if let Some(capture) = git {
        capture.validate(dir)?;
    }
    validate_alias(dir, &source_path)?;
    if before != after || before_root != stamp(&dir.dir_metadata()?)? {
        return Err(invalid("checkpoint workspace changed during capture"));
    }
    let encoded = serde_json::to_vec(&Inventory {
        entries,
        git: repository,
    })?;
    let mut file = objects.create(request, "workspace")?;
    file.write_all(&encoded)?;
    file.sync_all()?;
    drop(file);
    Ok(WorkspaceSnapshot {
        consistency: source.consistency,
        inventory: objects.publish(&objects.staging(request, "workspace")?)?,
    })
}

pub(super) fn inventory(
    objects: &Objects,
    snapshot: &WorkspaceSnapshot,
    usage: InventoryUse,
) -> Result<Vec<WorkspaceEntry>, StoreError> {
    read_inventory(
        std::io::BufReader::new(objects.read(&snapshot.inventory)?),
        usage,
    )
}

pub(super) fn verify(
    objects: &Objects,
    snapshot: &WorkspaceSnapshot,
    usage: InventoryUse,
) -> Result<VerifiedWorkspace, StoreError> {
    let entries = inventory(objects, snapshot, usage)?;
    VerifiedWorkspace::verify(entries, usage, |object| objects.read(object))
}

pub(super) fn materialize_verified(
    mut workspace: VerifiedWorkspace,
    dir: &Dir,
    objects: &Objects,
) -> Result<(), StoreError> {
    materialize_entries(workspace.entries, dir, |object| {
        match workspace.packs.remove(&object.digest) {
            Some(file) => Ok(file),
            None => objects.read(object),
        }
    })
}

/// The caller supplies an exclusively owned, empty destination.
pub(super) fn materialize_entries(
    entries: Vec<WorkspaceEntry>,
    dir: &Dir,
    mut open: impl FnMut(&ObjectRef) -> Result<std::fs::File, StoreError>,
) -> Result<(), StoreError> {
    if dir.entries()?.next().is_some() {
        return Err(invalid("checkpoint workspace destination is occupied"));
    }
    for entry in &entries {
        match entry {
            WorkspaceEntry::Directory { path } => {
                let (parent, name) = parent(dir, path)?;
                parent.create_dir(&name)?;
            }
            WorkspaceEntry::File {
                path,
                object,
                executable,
            } => {
                let (parent, name) = parent(dir, path)?;
                let mut source = open(object)?;
                if path == ".git/config" {
                    use std::io::Seek;
                    validate_config(&mut source)?;
                    source.rewind()?;
                }
                let mut options = OpenOptions::new();
                options
                    .write(true)
                    .create_new(true)
                    .follow(FollowSymlinks::No);
                #[cfg(unix)]
                {
                    use cap_std::fs::OpenOptionsExt;
                    options.mode(if *executable { 0o700 } else { 0o600 });
                }
                #[cfg(not(unix))]
                let _ = executable;
                let mut target = parent.open_with(name, &options)?;
                std::io::copy(&mut source, &mut target)?;
                target.sync_all()?;
            }
        }
    }
    // Inventory validation requires parents before children. Sync in reverse
    // order without holding one open descriptor per directory depth.
    #[cfg(unix)]
    {
        for entry in entries.iter().rev() {
            if let WorkspaceEntry::Directory { path } = entry {
                let (parent, name) = parent(dir, path)?;
                parent.open_dir_nofollow(name)?.open(".")?.sync_all()?;
            }
        }
        dir.open(".")?.sync_all()?;
    }
    Ok(())
}
