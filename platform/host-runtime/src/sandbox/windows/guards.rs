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
    windows::{
        create_private_directory, create_private_file, file_identity, open_nofollow,
        validate_private,
    },
};
use maka_sandbox::{
    account_home,
    filesystem::{Access, Compiled, Rule, Scope},
    windows::{
        acl::{Removal, Target},
        ensure_drained,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io,
    mem::{offset_of, size_of},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
};
use uuid::Uuid;
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    FILE_RENAME_INFO, FILE_RENAME_INFO_0, FILE_SHARE_READ, FileRenameInfo,
    GetFinalPathNameByHandleW, READ_CONTROL, SetFileInformationByHandle, VOLUME_NAME_GUID,
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    source: PathBuf,
    destination: PathBuf,
    directory: bool,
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
            let (target, pin) = Target::pin_read(&root)?;
            let registry_volume = preflight(&pin, &rules)?;
            targets.push(target);
            pins.push(pin);
            if native {
                // Native deny paths do not pin their writable ancestors. The
                // registry namespace must stay stable for every native tree,
                // including policies with no read-only carveouts.
                pin_writable_ancestors(policy, &root, &mut targets, &mut pins)?;
            }
            for rule in rules {
                materialize(
                    &root,
                    registry_volume,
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
    registry_volume: Uuid,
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
    materialize(root, registry_volume, parent, true, native)?;
    let (_identity, parent_handle) = if native {
        Target::pin_read(parent)?
    } else {
        Target::pin(parent)?
    };
    // Keep same-volume staging inside the PSEC-denied registry; cross-volume
    // targets stage as a sibling in the pinned parent so no-replace rename stays
    // atomic on one local volume without requiring volume-root write rights.
    let staging_dir = if volume_identity(&parent_handle)? == registry_volume {
        root
    } else {
        parent
    };
    stage_and_publish(root, staging_dir, path, directory)
}

fn stage_and_publish(
    root: &Path,
    staging_dir: &Path,
    path: &Path,
    directory: bool,
) -> io::Result<()> {
    let id = Uuid::new_v4();
    let name = format!("guard-{id}");
    let pending = Pending {
        source: staging_dir.join(format!(".maka-guard-{id}")),
        destination: path.to_owned(),
        directory,
    };
    // Native peers share the Host's OS account, so their PSEC policy denies the
    // entire registry. Account-backed peers are excluded by the private DACL.
    // After publication recovery follows only the durable object identity.
    store::publish(root, &format!("{name}.pending.json"), &pending)?;
    if directory {
        create_private_directory(&pending.source)?;
    } else {
        create_private_file(&pending.source)?.sync_all()?;
    }
    let rename_handle = open_for_publish(&pending.source, directory)?;
    let (target, captured) = Target::capture(&pending.source)?;
    verify_same_object(&rename_handle, &captured)?;
    drop(captured);
    verify_unmodified_staging(&rename_handle, &pending.source, directory)?;
    store::publish(root, &format!("{name}.json"), &target)?;
    match rename_handle_no_replace(&rename_handle, path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            drop(rename_handle);
            match target.remove_empty()? {
                Removal::Removed | Removal::Preserved => remove_record(root, &name)?,
                Removal::InUse => {}
            }
            Ok(())
        }
        Err(error) => Err(error),
    }
}

fn open_for_publish(path: &Path, directory: bool) -> io::Result<File> {
    let file = fs::OpenOptions::new()
        .access_mode(DELETE | READ_CONTROL | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    validate_private(&file)?;
    if file.metadata()?.is_dir() != directory {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "guard staging object type changed before publication",
        ));
    }
    Ok(file)
}

fn verify_same_object(first: &File, second: &File) -> io::Result<()> {
    let a = file_identity(first)?;
    let b = file_identity(second)?;
    if a.volume != b.volume || a.index != b.index {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "guard staging object changed before publication",
        ));
    }
    Ok(())
}

fn verify_unmodified_staging(handle: &File, path: &Path, directory: bool) -> io::Result<()> {
    if directory {
        if fs::read_dir(path)?.next().is_some() {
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

/// Atomically publish the held staging handle to `target` without clobbering an
/// existing entry, avoiding any path-reopen TOCTOU gap after `Target::capture`.
fn rename_handle_no_replace(handle: &File, target: &Path) -> io::Result<()> {
    let wide: Vec<u16> = target.as_os_str().encode_wide().collect();
    if wide.is_empty() || wide.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid Windows guard target path",
        ));
    }
    let name_bytes = wide
        .len()
        .checked_mul(size_of::<u16>())
        .and_then(|bytes| u32::try_from(bytes).ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "guard target path too long"))?;
    let header_size = offset_of!(FILE_RENAME_INFO, FileName);
    let total_bytes = wide
        .len()
        .checked_add(1)
        .and_then(|units| units.checked_mul(size_of::<u16>()))
        .and_then(|bytes| header_size.checked_add(bytes))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "guard target path too long"))?;
    let info_size = u32::try_from(total_bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "guard target path too long"))?;
    let mut buffer = vec![0u64; total_bytes.div_ceil(size_of::<u64>())];
    // SAFETY: `buffer` is 8-byte aligned (>= align_of::<FILE_RENAME_INFO>())
    // and holds the fixed header plus the NUL-terminated UTF-16 target path.
    unsafe {
        let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
        (*info).Anonymous = FILE_RENAME_INFO_0 {
            ReplaceIfExists: false,
        };
        (*info).RootDirectory = std::ptr::null_mut();
        (*info).FileNameLength = name_bytes;
        let dst = buffer
            .as_mut_ptr()
            .cast::<u8>()
            .add(header_size)
            .cast::<u16>();
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
        *dst.add(wide.len()) = 0;
        if SetFileInformationByHandle(
            handle.as_raw_handle(),
            FileRenameInfo,
            buffer.as_ptr().cast(),
            info_size,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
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
fn preflight(registry: &File, rules: &[&Rule]) -> io::Result<Uuid> {
    let registry_volume = volume_identity(registry)?;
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
                    let (_, file) = Target::pin_read(parent)?;
                    let _ = volume_identity(&file)?;
                    break;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(registry_volume)
}

fn volume_identity(file: &File) -> io::Result<Uuid> {
    // SAFETY: the first call only queries the required UTF-16 buffer length.
    let capacity = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            std::ptr::null_mut(),
            0,
            VOLUME_NAME_GUID,
        )
    };
    if capacity == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buffer = vec![0u16; capacity as usize];
    // SAFETY: valid held file and an output buffer with the reported capacity.
    let length = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            buffer.as_mut_ptr(),
            capacity,
            VOLUME_NAME_GUID,
        )
    };
    if length == 0 {
        return Err(io::Error::last_os_error());
    }
    if length >= capacity {
        return Err(io::Error::other(
            "guard volume namespace changed during preparation",
        ));
    }
    let name = String::from_utf16(&buffer[..length as usize]).map_err(io::Error::other)?;
    name.strip_prefix(r"\\?\Volume{")
        .and_then(|name| name.split_once(r"}\"))
        .and_then(|(id, _)| id.parse().ok())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "guard publication requires a local volume identity",
            )
        })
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
            .any(|path| path.starts_with(&pending.destination))
        {
            continue;
        }
        if let Some(target) = target {
            match target.remove_empty()? {
                Removal::InUse => continue,
                Removal::Removed | Removal::Preserved => remove_record(root, &name)?,
            }
        } else {
            // Publication cannot precede the durable identity record. The only
            // possible orphan is the private staging name from this intent.
            match open_nofollow(&pending.source, false) {
                Ok(file) => {
                    validate_private(&file)?;
                    drop(file);
                    let (target, file) = Target::capture(&pending.source)?;
                    drop(file);
                    match target.remove_empty()? {
                        Removal::InUse => continue,
                        Removal::Removed | Removal::Preserved => {}
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            remove_record(root, &name)?;
        }
    }
    Ok(())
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

        let dir_target = workspace.join(".maka");
        let file_target = workspace.join("sentinel.lock");
        stage_and_publish(&registry, workspace, &dir_target, true).unwrap();
        stage_and_publish(&registry, workspace, &file_target, false).unwrap();
        assert!(dir_target.is_dir());
        assert!(file_target.is_file());

        // Racing against an existing user file must not clobber it or leak staging entries.
        let existing = workspace.join("existing.txt");
        fs::write(&existing, "user-data").unwrap();
        stage_and_publish(&registry, workspace, &existing, false).unwrap();
        assert_eq!(fs::read_to_string(&existing).unwrap(), "user-data");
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
        assert_eq!(fs::read_to_string(&existing).unwrap(), "user-data");
    }
}
