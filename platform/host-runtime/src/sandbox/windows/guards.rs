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

use super::store;
use maka_event_log::root::{
    FileLease,
    windows::{PrivateSecurity, file_identity, validate_private},
};
use maka_sandbox::{
    account_home,
    filesystem::{Access, Compiled, Rule, Scope},
    windows::{
        acl::{Removal, Reopen, Target, is_device_offline},
        ensure_drained,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    fs::{self, File},
    io,
    mem::{offset_of, size_of, size_of_val},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle},
    },
    path::{Path, PathBuf},
    ptr,
};
use uuid::Uuid;
use windows_sys::{
    Wdk::{Foundation::OBJECT_ATTRIBUTES, Storage::FileSystem as nt},
    Win32::{
        Foundation::{
            GENERIC_READ, GENERIC_WRITE, OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError,
            STATUS_NO_MORE_FILES, UNICODE_STRING,
        },
        Storage::FileSystem::{
            DELETE, FILE_ATTRIBUTE_NORMAL, FILE_DISPOSITION_FLAG_DELETE,
            FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX,
            FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FileDispositionInfo,
            FileDispositionInfoEx, READ_CONTROL, SYNCHRONIZE, SetFileInformationByHandle,
        },
        System::IO::IO_STATUS_BLOCK,
    },
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    source: PathBuf,
    destination: PathBuf,
    directory: bool,
    #[serde(default)]
    staging_parent: Option<Target>,
}

/// Shared across installations belonging to this OS account. Each consumer
/// records its actual native Job before launch: a crashed Host's closed handles
/// alone do not prove that all of its descendants have stopped.
pub(super) struct Guards {
    root: PathBuf,
    id: Uuid,
    lease: FileLease,
    pins: Vec<File>,
}

pub(super) fn registry_root() -> io::Result<PathBuf> {
    account_home().map(|home| home.join(".maka-sandbox-guards"))
}

pub(super) fn recover() -> io::Result<()> {
    let root = registry_root()?;
    if !root.try_exists()? {
        return Ok(());
    }
    let _gate = store::admission(&root)?;
    collect(&root)
}
impl Guards {
    pub fn prepare(policy: &Compiled) -> io::Result<Self> {
        if policy.policy().default != Access::Read || !policy.policy().deny_globs.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Windows account sandbox requires a read-default path snapshot",
            ));
        }
        Self::prepare_rules(
            policy,
            policy
                .policy()
                .rules
                .iter()
                .filter(|rule| rule.access != Access::Write)
                .collect(),
            false,
        )
    }

    /// PSEC ignores missing grants and does not prevent renaming a writable
    /// ancestor around a read-only carveout. Materialize only those boundaries;
    /// native deny paths remain with the native enforcement owner.
    pub fn prepare_native(policy: &Compiled) -> io::Result<Self> {
        if !policy.policy().deny_globs.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "native filesystem guards require a process policy snapshot",
            ));
        }
        let rules = policy
            .policy()
            .rules
            .iter()
            .filter(|rule| {
                rule.access == Access::Read && policy.inherited_access(rule) == Access::Write
            })
            .collect::<Vec<_>>();
        Self::prepare_rules(policy, rules, true)
    }

    fn prepare_rules(policy: &Compiled, rules: Vec<&Rule>, native: bool) -> io::Result<Self> {
        // Resolve through the account token, not USERPROFILE or a particular
        // State Root. Separate Hosts must coordinate on the same namespace.
        let root = registry_root()?;
        maka_event_log::root::private_directory(&root)?;
        store::lease_file(&root.join("admission.lock"))?;
        let _gate = store::admission(&root)?;
        collect(&root)?;
        let id = Uuid::new_v4();
        let name = format!("lease-{id}");
        store::lease_file(&root.join(format!("{name}.lock")))?;
        let lease = FileLease::acquire(&root.join(format!("{name}.lock")))?;
        let mut pins = Vec::new();
        let mut targets = Vec::new();
        let result = (|| {
            let (registry_target, registry_pin) = Target::pin_read(&root)?;
            preflight(&rules)?;
            targets.push(registry_target.clone());
            if native {
                // Native deny paths do not pin their writable ancestors. The
                // registry namespace must stay stable for every native tree,
                // including policies with no read-only carveouts.
                pin_writable_ancestors(policy, &root, &mut targets, &mut pins)?;
            }
            for rule in rules {
                materialize(
                    &root,
                    &registry_target,
                    &registry_pin,
                    &rule.path,
                    rule.scope == Scope::Subtree,
                    native,
                )?;
                let (target, pin) = if native {
                    Target::pin_read(&rule.path)?
                } else {
                    Target::pin(&rule.path)?
                };
                if !targets.contains(&target) {
                    targets.push(target);
                    pins.push(pin);
                }
                if native {
                    pin_writable_ancestors(policy, &rule.path, &mut targets, &mut pins)?;
                }
            }
            pins.push(registry_pin);
            store::publish(&root, &format!("{name}.json"), &targets)
        })();
        if let Err(error) = result {
            drop(pins);
            drop(lease);
            return match collect(&root) {
                Ok(()) => Err(error),
                Err(cleanup) => Err(io::Error::other(
                    maka_agent_facts::tools::ToolError::CleanupUnconfirmed(cleanup.to_string()),
                )),
            };
        }
        Ok(Self {
            root,
            id,
            lease,
            pins,
        })
    }

    /// Persist before the first native process is created.
    pub fn bind(&self, execution: Uuid) -> io::Result<()> {
        let _gate = store::admission(&self.root)?;
        store::publish(
            &self.root,
            &format!("lease-{}.job.json", self.id),
            &execution,
        )
    }

    pub fn finish(self) -> io::Result<()> {
        let Self {
            root, lease, pins, ..
        } = self;
        drop(pins);
        drop(lease);
        let _gate = store::admission(&root)?;
        collect(&root)
    }
}

fn materialize(
    root: &Path,
    registry_target: &Target,
    registry_pin: &File,
    path: &Path,
    directory: bool,
    native: bool,
) -> io::Result<()> {
    match path.symlink_metadata() {
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("guard has no parent"))?;
    materialize(root, registry_target, registry_pin, parent, true, native)?;
    let (parent_target, parent_handle) = if native {
        Target::pin_read(parent)?
    } else {
        Target::pin(parent)?
    };
    // Keep same-volume staging inside the PSEC-denied registry; cross-volume
    // targets stage as a sibling in the pinned parent so no-replace rename stays
    // atomic on one local volume without requiring volume-root write rights.
    let (staging_dir, staging_parent, staging_parent_target) =
        if parent_target.volume() == registry_target.volume() {
            (root, registry_pin, registry_target)
        } else {
            (parent, &parent_handle, &parent_target)
        };
    stage_and_publish(
        root,
        staging_dir,
        staging_parent,
        staging_parent_target,
        &parent_handle,
        path,
        directory,
    )
}

fn stage_and_publish(
    root: &Path,
    staging_dir: &Path,
    staging_parent: &File,
    staging_parent_target: &Target,
    dest_parent: &File,
    path: &Path,
    directory: bool,
) -> io::Result<()> {
    let dest_name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "guard has no file name"))?;
    let id = Uuid::new_v4();
    let name = format!("guard-{id}");
    let staging_name = format!(".maka-guard-{id}");
    let pending = Pending {
        source: staging_dir.join(&staging_name),
        destination: path.to_owned(),
        directory,
        staging_parent: Some(staging_parent_target.clone()),
    };
    // PrivateSecurity DACLs exclude account-backed peers and foreign OS
    // accounts, while same-volume staging also sits inside the PSEC-denied
    // registry. Cross-volume sibling staging lives outside that registry where
    // native MXC peers share the OS account, so publication holds the creation
    // handle and re-verifies unmodified state right before rename; after
    // publication recovery follows only the durable object identity.
    store::publish(root, &format!("{name}.pending.json"), &pending)?;
    let mut handle = Some(create_staging_entry(
        staging_parent,
        OsStr::new(&staging_name),
        directory,
    )?);
    let outcome = (|| -> io::Result<()> {
        let file = handle.as_mut().expect("staging handle");
        if !directory {
            file.sync_all()?;
        }
        let target = Target::capture_handle(file)?;
        store::publish(root, &format!("{name}.json"), &target)?;
        verify_unmodified_staging(file, directory)?;
        match rename_noreplace(file, dest_parent, dest_name) {
            Ok(()) => {
                handle = None;
                Ok(())
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let file = handle.take().expect("staging handle");
                cleanup_unpublished_staging(root, &name, file, directory)
            }
            Err(error) => Err(error),
        }
    })();
    if outcome.is_err()
        && let Some(file) = handle.take()
    {
        let _ = cleanup_unpublished_staging(root, &name, file, directory);
    }
    outcome
}

fn cleanup_unpublished_staging(
    root: &Path,
    name: &str,
    handle: File,
    directory: bool,
) -> io::Result<()> {
    verify_unmodified_staging(&handle, directory)?;
    match mark_deleted(&handle) {
        Ok(()) => {
            drop(handle);
            remove_record(root, name)
        }
        Err(error) if error.raw_os_error() == Some(145) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "guard staging directory was populated before cleanup",
        )),
        Err(error) => Err(error),
    }
}

fn nt_status(value: i32) -> io::Result<()> {
    if value < 0 {
        // SAFETY: pure mapping from the NT status returned by the native syscall.
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(value) } as i32,
        ));
    }
    Ok(())
}

fn single_component(name: &OsStr) -> io::Result<Vec<u16>> {
    let wide: Vec<u16> = name.encode_wide().collect();
    if Path::new(name).file_name() != Some(name)
        || wide.is_empty()
        || wide.iter().any(|c| matches!(*c, 0 | 58 | 47 | 92))
        || wide.len() > (u16::MAX / 2) as usize
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected one Windows file name",
        ));
    }
    Ok(wide)
}

fn open_at(
    parent: &File,
    name: &OsStr,
    access: u32,
    disposition: u32,
    options: u32,
    security: Option<&PrivateSecurity>,
    share: u32,
) -> io::Result<File> {
    let mut wide = single_component(name)?;
    let bytes = size_of_val(&wide[..]) as u16;
    let name = UNICODE_STRING {
        Buffer: wide.as_mut_ptr(),
        Length: bytes,
        MaximumLength: bytes,
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle(),
        ObjectName: &name,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: security
            .map_or(ptr::null(), |s| s.attributes().lpSecurityDescriptor.cast()),
        ..Default::default()
    };
    let mut handle = ptr::null_mut();
    // SAFETY: `parent`, `security`, `wide`, and out parameters outlive the synchronous call.
    nt_status(unsafe {
        nt::NtCreateFile(
            &mut handle,
            access | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            &attributes,
            &mut IO_STATUS_BLOCK::default(),
            ptr::null(),
            FILE_ATTRIBUTE_NORMAL,
            share,
            disposition,
            options | nt::FILE_OPEN_REPARSE_POINT | nt::FILE_SYNCHRONOUS_IO_NONALERT,
            ptr::null(),
            0,
        )
    })?;
    // SAFETY: successful NtCreateFile transferred ownership of one file handle.
    Ok(unsafe { File::from_raw_handle(handle) })
}

fn create_staging_entry(parent: &File, name: &OsStr, directory: bool) -> io::Result<File> {
    let security = PrivateSecurity::current_account()?;
    let (access, options) = if directory {
        (
            FILE_LIST_DIRECTORY | DELETE | READ_CONTROL | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            nt::FILE_DIRECTORY_FILE,
        )
    } else {
        (
            GENERIC_READ
                | GENERIC_WRITE
                | DELETE
                | READ_CONTROL
                | FILE_READ_ATTRIBUTES
                | SYNCHRONIZE,
            nt::FILE_NON_DIRECTORY_FILE,
        )
    };
    let file = open_at(
        parent,
        name,
        access,
        nt::FILE_CREATE,
        options,
        Some(&security),
        0,
    )?;
    if maka_sandbox::windows::is_disallowed_reparse_point(&file)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "reparse point in guard staging",
        ));
    }
    validate_private(&file)?;
    Ok(file)
}

fn directory_is_empty(directory: &File) -> io::Result<bool> {
    let mut restart = true;
    let mut buffer = [0u64; 2048];
    loop {
        let mut block = IO_STATUS_BLOCK::default();
        // SAFETY: synchronous directory handle and aligned stack buffer outlive query.
        let code = unsafe {
            nt::NtQueryDirectoryFile(
                directory.as_raw_handle(),
                ptr::null_mut(),
                None,
                ptr::null(),
                &mut block,
                buffer.as_mut_ptr().cast(),
                size_of_val(&buffer) as u32,
                nt::FileNamesInformation,
                false,
                ptr::null(),
                restart,
            )
        };
        restart = false;
        if code == STATUS_NO_MORE_FILES {
            return Ok(true);
        }
        nt_status(code)?;
        let mut offset = 0;
        loop {
            // SAFETY: FileNamesInformation links valid records with relative NextEntryOffset.
            let record = unsafe {
                buffer
                    .as_ptr()
                    .cast::<u8>()
                    .add(offset)
                    .cast::<nt::FILE_NAMES_INFORMATION>()
            };
            let (next, name) = unsafe {
                let count = (*record).FileNameLength as usize / 2;
                (
                    (*record).NextEntryOffset,
                    std::slice::from_raw_parts(
                        ptr::addr_of!((*record).FileName).cast::<u16>(),
                        count,
                    ),
                )
            };
            if name != [46] && name != [46, 46] {
                return Ok(false);
            }
            if next == 0 {
                break;
            }
            offset += next as usize;
        }
    }
}

fn verify_unmodified_staging(handle: &File, directory: bool) -> io::Result<()> {
    if directory {
        if !directory_is_empty(handle)? {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "guard staging directory was populated before publication",
            ));
        }
    } else {
        let id = file_identity(handle)?;
        if handle.metadata()?.len() != 0 || id.links != 1 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "guard staging file was modified before publication",
            ));
        }
    }
    Ok(())
}

/// Atomically publish the held staging handle relative to `dest_parent` without
/// clobbering an existing entry or re-resolving full paths.
fn rename_noreplace(file: &File, dest_parent: &File, dest_name: &OsStr) -> io::Result<()> {
    let name = single_component(dest_name)?;
    let bytes = size_of_val(&name[..]);
    let length = (offset_of!(nt::FILE_RENAME_INFORMATION, FileName) + bytes)
        .max(size_of::<nt::FILE_RENAME_INFORMATION>());
    let mut storage = vec![0usize; length.div_ceil(size_of::<usize>())];
    let info = storage.as_mut_ptr().cast::<nt::FILE_RENAME_INFORMATION>();
    // SAFETY: zeroed pointer-aligned storage leaves ReplaceIfExists false and
    // fits the UTF-16 destination component relative to `dest_parent`.
    unsafe {
        (*info).RootDirectory = dest_parent.as_raw_handle();
        (*info).FileNameLength = bytes as u32;
        ptr::copy_nonoverlapping(
            name.as_ptr(),
            ptr::addr_of_mut!((*info).FileName).cast(),
            name.len(),
        );
        nt_status(nt::NtSetInformationFile(
            file.as_raw_handle(),
            &mut IO_STATUS_BLOCK::default(),
            info.cast(),
            length as u32,
            nt::FileRenameInformation,
        ))
    }
}

fn mark_deleted(file: &File) -> io::Result<()> {
    let disposition = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
    };
    // SAFETY: `file` holds DELETE access and matches FILE_DISPOSITION_INFO_EX layout.
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfoEx,
            ptr::from_ref(&disposition).cast(),
            size_of_val(&disposition) as u32,
        )
    } != 0
    {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if !matches!(error.raw_os_error(), Some(1 | 50 | 87)) {
        return Err(error);
    }
    let fallback = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: fallback layout matches FileDispositionInfo for non-POSIX volumes.
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            ptr::from_ref(&fallback).cast(),
            size_of_val(&fallback) as u32,
        )
    } != 0
    {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn pin_writable_ancestors(
    policy: &Compiled,
    path: &Path,
    targets: &mut Vec<Target>,
    pins: &mut Vec<File>,
) -> io::Result<()> {
    for ancestor in path.ancestors().skip(1) {
        if policy.access(ancestor) == Access::Write {
            let (target, pin) = Target::pin_read(ancestor)?;
            if !targets.contains(&target) {
                targets.push(target);
                pins.push(pin);
            }
        }
    }
    Ok(())
}

/// Publishing a placeholder requires a local volume supporting persistent file
/// IDs for crash recovery. Check every missing boundary's existing parent before
/// creating any staging objects, rather than relying on drive letters.
fn preflight(rules: &[&Rule]) -> io::Result<()> {
    for rule in rules {
        match rule.path.symlink_metadata() {
            Ok(_) => continue,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        for parent in rule.path.ancestors().skip(1) {
            match parent.symlink_metadata() {
                Ok(metadata) => {
                    if !metadata.is_dir() {
                        return Err(io::Error::new(
                            io::ErrorKind::NotADirectory,
                            "guard parent is not a directory",
                        ));
                    }
                    let _ = Target::pin_read(parent)?;
                    break;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

fn active_targets(root: &Path) -> io::Result<Vec<Target>> {
    let mut active = Vec::new();
    for entry in fs::read_dir(root)? {
        let filename = entry?.file_name();
        let Some(name) = filename
            .to_str()
            .and_then(|name| name.strip_suffix(".lock"))
            .filter(|name| name.starts_with("lease-"))
        else {
            continue;
        };
        let lock = root.join(format!("{name}.lock"));
        let lease = match FileLease::acquire(&lock) {
            Ok(lease) => Some(lease),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => None,
            Err(error) => return Err(error),
        };
        let job: Option<Uuid> = store::read(&root.join(format!("{name}.job.json")))?;
        let mut running = lease.is_none();
        if let Some(job) = job {
            match ensure_drained(job) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => running = true,
                Err(error) => return Err(error),
            }
        }
        if running {
            active.extend(store::required::<Vec<Target>>(
                &root.join(format!("{name}.json")),
            )?);
        } else {
            for suffix in ["job.json", "json"] {
                store::remove(&root.join(format!("{name}.{suffix}")))?;
            }
            drop(lease);
            // Unique execution identities are never reused; unlinking this
            // inactive lease cannot split future lifecycle ownership.
            store::remove(&lock)?;
        }
    }
    Ok(active)
}

fn collect(root: &Path) -> io::Result<()> {
    let active = active_targets(root)?;
    let (registry_target, registry_handle) = Target::pin_read(root)?;
    let mut entries = Vec::new();
    for entry in fs::read_dir(root)? {
        let filename = entry?.file_name();
        let Some(name) = filename
            .to_str()
            .and_then(|name| name.strip_suffix(".pending.json"))
            .filter(|name| name.starts_with("guard-"))
        else {
            continue;
        };
        let pending: Pending = store::required(&root.join(format!("{name}.pending.json")))?;
        let target = store::read::<Target>(&root.join(format!("{name}.json")))?;
        entries.push((name.to_owned(), pending, target));
    }
    let active_paths: Vec<_> = entries
        .iter()
        .filter(|(_, _, target)| {
            target
                .as_ref()
                .is_some_and(|target| active.contains(target))
        })
        .map(|(_, pending, _)| pending.destination.clone())
        .collect();
    // Children precede synthetic parents. Parents of live guards must remain
    // recorded, rather than being mistaken for user-populated directories.
    entries
        .sort_by_key(|(_, pending, _)| std::cmp::Reverse(pending.destination.components().count()));
    for (name, pending, target) in entries {
        if active_paths
            .iter()
            .any(|path| maka_sandbox::path_within(path, &pending.destination))
        {
            continue;
        }
        if let Some(target) = target {
            match target.remove_empty()? {
                Removal::InUse | Removal::VolumeOffline => continue,
                Removal::Removed | Removal::Preserved => remove_record(root, &name)?,
            }
        } else {
            match collect_pending_staging(root, &registry_target, &registry_handle, &pending)? {
                Removal::InUse | Removal::VolumeOffline => continue,
                Removal::Removed | Removal::Preserved => remove_record(root, &name)?,
            }
        }
    }
    Ok(())
}

fn collect_pending_staging(
    root: &Path,
    registry_target: &Target,
    registry_handle: &File,
    pending: &Pending,
) -> io::Result<Removal> {
    let (in_registry, owned_parent) = match &pending.staging_parent {
        Some(parent_target) if parent_target == registry_target => (true, None),
        Some(parent_target) => match parent_target.reopen_read_if_online() {
            Ok(Reopen::Open(handle)) => (false, Some(handle)),
            Ok(Reopen::Deleted) => return Ok(Removal::Removed),
            Ok(Reopen::VolumeOffline) => return Ok(Removal::VolumeOffline),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                return Ok(Removal::InUse);
            }
            Err(error) => return Err(error),
        },
        None => {
            if pending.source.parent() == Some(root) {
                (true, None)
            } else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "pending guard missing staging parent identity",
                ));
            }
        }
    };
    let parent_handle = owned_parent.as_ref().unwrap_or(registry_handle);
    let staging_name = pending.source.file_name().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "invalid pending guard source")
    })?;
    let file = match open_at(
        parent_handle,
        staging_name,
        DELETE | READ_CONTROL | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        nt::FILE_OPEN,
        0,
        None,
        FILE_SHARE_READ,
    ) {
        Ok(file) => file,
        Err(error) if is_device_offline(&error) => return Ok(Removal::VolumeOffline),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Removal::Removed),
        Err(error) if error.raw_os_error() == Some(32) => return Ok(Removal::InUse),
        Err(error) if !in_registry && error.kind() == io::ErrorKind::PermissionDenied => {
            return Ok(Removal::Preserved);
        }
        Err(error) => return Err(error),
    };
    let metadata = match file.metadata() {
        Ok(metadata) => metadata,
        Err(error) if is_device_offline(&error) => return Ok(Removal::VolumeOffline),
        Err(error) => return Err(error),
    };
    let private = match validate_private(&file) {
        Ok(()) => true,
        Err(error) if is_device_offline(&error) => return Ok(Removal::VolumeOffline),
        Err(_) => false,
    };
    let disallowed_reparse = match maka_sandbox::windows::is_disallowed_reparse_point(&file) {
        Ok(disallowed) => disallowed,
        Err(error) if is_device_offline(&error) => return Ok(Removal::VolumeOffline),
        Err(error) => return Err(error),
    };
    if disallowed_reparse || metadata.is_dir() != pending.directory || !private {
        return if in_registry {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "pending guard staging entry is no longer private",
            ))
        } else {
            Ok(Removal::Preserved)
        };
    }
    if !pending.directory {
        let id = match file_identity(&file) {
            Ok(id) => id,
            Err(error) if is_device_offline(&error) => return Ok(Removal::VolumeOffline),
            Err(error) => return Err(error),
        };
        if metadata.len() != 0 || id.links != 1 {
            return Ok(Removal::Preserved);
        }
    }
    match mark_deleted(&file) {
        Ok(()) => {
            drop(file);
            Ok(Removal::Removed)
        }
        Err(error) if is_device_offline(&error) => Ok(Removal::VolumeOffline),
        Err(error) if error.raw_os_error() == Some(32) => Ok(Removal::InUse),
        Err(error) if error.raw_os_error() == Some(145) => Ok(Removal::Preserved),
        Err(error) => Err(error),
    }
}

fn remove_record(root: &Path, name: &str) -> io::Result<()> {
    // The object was removed or preserved as user data before either record
    // disappears. An interrupted removal of the second record is harmless.
    store::remove(&root.join(format!("{name}.json")))?;
    store::remove(&root.join(format!("{name}.pending.json")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_sandbox::{
        filesystem::{Policy, Rule},
        windows::ExecutionJob,
    };
    use std::os::windows::io::AsHandle;

    #[test]
    fn registry_root_uses_os_account_even_with_overridden_home() {
        const EXPECTED: &str = "MAKA_TEST_GUARD_REGISTRY_ACCOUNT_HOME";
        if let Some(expected) = std::env::var_os(EXPECTED) {
            assert_eq!(
                registry_root().unwrap(),
                PathBuf::from(expected).join(".maka-sandbox-guards"),
            );
            return;
        }
        let home = account_home().unwrap();
        let overridden = tempfile::tempdir().unwrap();
        assert_ne!(home, overridden.path());
        let qualified = concat!(
            module_path!(),
            "::registry_root_uses_os_account_even_with_overridden_home"
        );
        let test = qualified.split_once("::").unwrap().1;
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(EXPECTED, home)
            .env("HOME", overridden.path())
            .env("USERPROFILE", overridden.path())
            .env("HOMEDRIVE", overridden.path())
            .env("HOMEPATH", overridden.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "child must actually execute the registry lookup regression",
        );
    }

    #[test]
    fn protection_outlives_peer_settlement_and_a_lost_host_until_its_native_tree_exits() {
        protection_lifetime(Guards::prepare);
    }

    #[test]
    fn native_protection_outlives_peer_settlement_and_a_lost_host_until_its_tree_exits() {
        protection_lifetime(Guards::prepare_native);
    }

    fn protection_lifetime(prepare: fn(&Compiled) -> io::Result<Guards>) {
        let directory = tempfile::tempdir().unwrap();
        let canonical = directory.path().canonicalize().unwrap();
        let root =
            std::path::Path::new(maka_fs_tools::workspace::project::host_path(&canonical).unwrap());
        let boundary = root.join("missing/protected");
        let policy = Policy {
            default: Access::Read,
            rules: vec![
                Rule::subtree(root, Access::Write),
                Rule::subtree(&boundary, Access::Read),
            ],
            deny_globs: vec![],
        }
        .compile()
        .unwrap();
        let first = prepare(&policy).unwrap();
        let survivor = prepare(&policy).unwrap();
        first.finish().unwrap();
        assert!(
            boundary.is_dir(),
            "one consumer must not revoke its peer's protection"
        );

        let id = Uuid::new_v4();
        let job = ExecutionJob::create(id).unwrap();
        let executable = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let mut child = std::process::Command::new(executable)
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 30",
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        job.assign(child.as_handle()).unwrap();
        survivor.bind(id).unwrap();
        drop(survivor); // Lost Host handles do not prove the Job has drained.
        let result = recover();
        let retained = boundary.is_dir();
        drop(job);
        child.wait().unwrap();
        result.unwrap();
        assert!(
            retained,
            "recovery must observe the native execution, not only file leases"
        );
        recover().unwrap();
        assert!(
            !root.join("missing").exists(),
            "last settlement must collect empty synthetic parents"
        );
    }

    #[test]
    fn sibling_staging_publishes_recovers_and_preserves_existing_targets() {
        let registry_dir = tempfile::tempdir().unwrap();
        let workspace_dir = tempfile::tempdir().unwrap();
        let registry_canonical = registry_dir.path().canonicalize().unwrap();
        let workspace_canonical = workspace_dir.path().canonicalize().unwrap();
        let registry =
            Path::new(maka_fs_tools::workspace::project::host_path(&registry_canonical).unwrap())
                .join("guards");
        let workspace =
            Path::new(maka_fs_tools::workspace::project::host_path(&workspace_canonical).unwrap());
        maka_event_log::root::private_directory(&registry).unwrap();
        let (workspace_target, workspace_handle) = Target::pin_read(workspace).unwrap();

        let dir_target = workspace.join(".maka");
        let file_target = workspace.join("sentinel.lock");
        stage_and_publish(
            &registry,
            workspace,
            &workspace_handle,
            &workspace_target,
            &workspace_handle,
            &dir_target,
            true,
        )
        .unwrap();
        stage_and_publish(
            &registry,
            workspace,
            &workspace_handle,
            &workspace_target,
            &workspace_handle,
            &file_target,
            false,
        )
        .unwrap();
        assert!(dir_target.is_dir());
        assert!(file_target.is_file());

        // Racing against an existing file or directory must not clobber it or leak staging entries.
        let existing_file = workspace.join("existing.txt");
        fs::write(&existing_file, "user-data").unwrap();
        let existing_dir = workspace.join("existing-dir");
        fs::create_dir(&existing_dir).unwrap();
        let nested_user = existing_dir.join("keep.txt");
        fs::write(&nested_user, "nested-user-data").unwrap();

        for (target_path, is_dir) in [
            (&existing_file, false),
            (&existing_file, true),
            (&existing_dir, true),
            (&existing_dir, false),
        ] {
            stage_and_publish(
                &registry,
                workspace,
                &workspace_handle,
                &workspace_target,
                &workspace_handle,
                target_path,
                is_dir,
            )
            .unwrap();
        }
        assert_eq!(fs::read_to_string(&existing_file).unwrap(), "user-data");
        assert_eq!(
            fs::read_to_string(&nested_user).unwrap(),
            "nested-user-data"
        );
        assert!(fs::read_dir(workspace).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".maka-guard-")
        }));

        collect(&registry).unwrap();
        assert!(!dir_target.exists());
        assert!(!file_target.exists());
        assert_eq!(fs::read_to_string(&existing_file).unwrap(), "user-data");
        assert_eq!(
            fs::read_to_string(&nested_user).unwrap(),
            "nested-user-data"
        );
        assert!(fs::read_dir(&registry).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("guard-")
        }));
    }

    #[test]
    fn pre_publication_crash_recovery_removes_empty_and_preserves_modified_staging() {
        let registry_dir = tempfile::tempdir().unwrap();
        let workspace_dir = tempfile::tempdir().unwrap();
        let gone_dir = tempfile::tempdir().unwrap();
        let registry_canonical = registry_dir.path().canonicalize().unwrap();
        let workspace_canonical = workspace_dir.path().canonicalize().unwrap();
        let registry =
            Path::new(maka_fs_tools::workspace::project::host_path(&registry_canonical).unwrap())
                .join("guards");
        let workspace =
            Path::new(maka_fs_tools::workspace::project::host_path(&workspace_canonical).unwrap());
        let gone_canonical = gone_dir.path().canonicalize().unwrap();
        let gone_workspace =
            Path::new(maka_fs_tools::workspace::project::host_path(&gone_canonical).unwrap())
                .to_owned();
        maka_event_log::root::private_directory(&registry).unwrap();
        let (workspace_target, workspace_handle) = Target::pin_read(workspace).unwrap();
        let (gone_target, gone_handle) = Target::pin_read(&gone_workspace).unwrap();
        drop(gone_handle);

        let record_pending =
            |id: Uuid, source: PathBuf, destination: PathBuf, directory: bool, parent: Target| {
                let pending = Pending {
                    source,
                    destination,
                    directory,
                    staging_parent: Some(parent),
                };
                store::publish(&registry, &format!("guard-{id}.pending.json"), &pending).unwrap();
            };

        let empty_file_id = Uuid::new_v4();
        let empty_file_src = workspace.join(format!(".maka-guard-{empty_file_id}"));
        create_staging_entry(
            &workspace_handle,
            OsStr::new(&format!(".maka-guard-{empty_file_id}")),
            false,
        )
        .unwrap();
        record_pending(
            empty_file_id,
            empty_file_src.clone(),
            workspace.join("unused-file"),
            false,
            workspace_target.clone(),
        );

        let empty_dir_id = Uuid::new_v4();
        let empty_dir_src = workspace.join(format!(".maka-guard-{empty_dir_id}"));
        create_staging_entry(
            &workspace_handle,
            OsStr::new(&format!(".maka-guard-{empty_dir_id}")),
            true,
        )
        .unwrap();
        record_pending(
            empty_dir_id,
            empty_dir_src.clone(),
            workspace.join("unused-dir"),
            true,
            workspace_target.clone(),
        );

        let dirty_file_id = Uuid::new_v4();
        let dirty_file_src = workspace.join(format!(".maka-guard-{dirty_file_id}"));
        {
            use std::io::Write;
            let mut file = create_staging_entry(
                &workspace_handle,
                OsStr::new(&format!(".maka-guard-{dirty_file_id}")),
                false,
            )
            .unwrap();
            file.write_all(b"modified").unwrap();
        }
        record_pending(
            dirty_file_id,
            dirty_file_src.clone(),
            workspace.join("dirty-file"),
            false,
            workspace_target.clone(),
        );

        let dirty_dir_id = Uuid::new_v4();
        let dirty_dir_src = workspace.join(format!(".maka-guard-{dirty_dir_id}"));
        create_staging_entry(
            &workspace_handle,
            OsStr::new(&format!(".maka-guard-{dirty_dir_id}")),
            true,
        )
        .unwrap();
        fs::write(dirty_dir_src.join("child.txt"), "keep").unwrap();
        record_pending(
            dirty_dir_id,
            dirty_dir_src.clone(),
            workspace.join("dirty-dir"),
            true,
            workspace_target,
        );

        let gone_id = Uuid::new_v4();
        record_pending(
            gone_id,
            gone_workspace.join(format!(".maka-guard-{gone_id}")),
            gone_workspace.join("gone"),
            false,
            gone_target,
        );
        drop(gone_dir);

        collect(&registry).unwrap();
        assert!(!empty_file_src.exists());
        assert!(!empty_dir_src.exists());
        assert_eq!(fs::read_to_string(&dirty_file_src).unwrap(), "modified");
        assert_eq!(
            fs::read_to_string(dirty_dir_src.join("child.txt")).unwrap(),
            "keep"
        );
        assert!(fs::read_dir(&registry).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("guard-")
        }));
    }

    #[test]
    fn offline_volume_records_are_retained_without_blocking_online_collection() {
        let registry_dir = tempfile::tempdir().unwrap();
        let workspace_dir = tempfile::tempdir().unwrap();
        let registry_canonical = registry_dir.path().canonicalize().unwrap();
        let workspace_canonical = workspace_dir.path().canonicalize().unwrap();
        let registry =
            Path::new(maka_fs_tools::workspace::project::host_path(&registry_canonical).unwrap())
                .join("guards");
        let workspace =
            Path::new(maka_fs_tools::workspace::project::host_path(&workspace_canonical).unwrap());
        maka_event_log::root::private_directory(&registry).unwrap();
        let (workspace_target, workspace_handle) = Target::pin_read(workspace).unwrap();

        let online_target = workspace.join("online-guard");
        stage_and_publish(
            &registry,
            workspace,
            &workspace_handle,
            &workspace_target,
            &workspace_handle,
            &online_target,
            false,
        )
        .unwrap();
        assert!(online_target.is_file());

        let file_id = [2u8; 16];
        let offline_target: Target = serde_json::from_value(serde_json::json!({
            "volume": Uuid::new_v4(),
            "serial": 1,
            "file": file_id,
        }))
        .unwrap();

        let offline_post_id = Uuid::new_v4();
        store::publish(
            &registry,
            &format!("guard-{offline_post_id}.pending.json"),
            &Pending {
                source: PathBuf::from(r"Z:\repo\.maka-guard-post"),
                destination: PathBuf::from(r"Z:\repo\.maka"),
                directory: true,
                staging_parent: Some(offline_target.clone()),
            },
        )
        .unwrap();
        store::publish(
            &registry,
            &format!("guard-{offline_post_id}.json"),
            &offline_target,
        )
        .unwrap();

        let offline_pre_id = Uuid::new_v4();
        store::publish(
            &registry,
            &format!("guard-{offline_pre_id}.pending.json"),
            &Pending {
                source: PathBuf::from(r"Z:\repo\.maka-guard-pre"),
                destination: PathBuf::from(r"Z:\repo\sentinel.lock"),
                directory: false,
                staging_parent: Some(offline_target),
            },
        )
        .unwrap();

        collect(&registry).unwrap();
        assert!(!online_target.exists());
        assert!(
            registry
                .join(format!("guard-{offline_post_id}.pending.json"))
                .is_file()
        );
        assert!(
            registry
                .join(format!("guard-{offline_post_id}.json"))
                .is_file()
        );
        assert!(
            registry
                .join(format!("guard-{offline_pre_id}.pending.json"))
                .is_file()
        );
        let remaining_guards: Vec<_> = fs::read_dir(&registry)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("guard-"))
            .collect();
        assert_eq!(remaining_guards.len(), 3);
    }

    #[test]
    fn directory_is_empty_and_cleanup_refuse_populated_staging_directory() {
        let registry_dir = tempfile::tempdir().unwrap();
        let workspace_dir = tempfile::tempdir().unwrap();
        let registry_canonical = registry_dir.path().canonicalize().unwrap();
        let workspace_canonical = workspace_dir.path().canonicalize().unwrap();
        let registry =
            Path::new(maka_fs_tools::workspace::project::host_path(&registry_canonical).unwrap())
                .join("guards");
        let workspace =
            Path::new(maka_fs_tools::workspace::project::host_path(&workspace_canonical).unwrap());
        maka_event_log::root::private_directory(&registry).unwrap();
        let (workspace_target, workspace_handle) = Target::pin_read(workspace).unwrap();

        let id = Uuid::new_v4();
        let name = format!("guard-{id}");
        let staging_name = format!(".maka-guard-{id}");
        let staging_path = workspace.join(&staging_name);
        store::publish(
            &registry,
            &format!("{name}.pending.json"),
            &Pending {
                source: staging_path.clone(),
                destination: workspace.join("target-dir"),
                directory: true,
                staging_parent: Some(workspace_target),
            },
        )
        .unwrap();

        let handle =
            create_staging_entry(&workspace_handle, OsStr::new(&staging_name), true).unwrap();
        let child = staging_path.join("populated.txt");
        fs::write(&child, "peer-write").unwrap();

        let verify_error = verify_unmodified_staging(&handle, true).unwrap_err();
        assert_eq!(verify_error.kind(), io::ErrorKind::PermissionDenied);

        let cleanup_error =
            cleanup_unpublished_staging(&registry, &name, handle, true).unwrap_err();
        assert_eq!(cleanup_error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read_to_string(&child).unwrap(), "peer-write");
        assert!(registry.join(format!("{name}.pending.json")).is_file());
    }
}
