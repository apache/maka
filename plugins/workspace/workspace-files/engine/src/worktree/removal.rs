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

use super::{Binding, Worktrees, ownership};
use crate::workspace::invalid;
use std::{fs, io, path::Path};

const RETIRED: &str = "retired";

impl Worktrees {
    /// Permanently retire an allocation after all users and writers have drained.
    /// Retry after interruption. Keep user branches and commits; the tiny owned
    /// allocation tombstone prevents a stale binding from recreating the checkout.
    pub fn remove(&self, binding: &Binding) -> io::Result<()> {
        self.validate(binding)?;
        let _owner = ownership::lock(&self.root, binding)?;
        let allocation = binding.directory.parent().expect("validated layout");
        let admin = binding.admin();
        let retired = is_retired(binding)?;
        if directory_exists(&admin)? {
            // The owner is removed last. An empty directory is the only valid
            // interruption point after unlinking it and before removing admin.
            if !retired || fs::read_dir(&admin)?.next().is_some() {
                ownership::verify(&admin, binding)?;
            }
        }
        directory_exists(&binding.directory)?;
        directory_exists(&allocation.join("checkout"))?;
        if !retired {
            ownership::write_new(&allocation.join(RETIRED), b"retired\n")?;
            ownership::sync(allocation)?;
        }
        let repo = gix::open::Options::isolated()
            .strict_config(true)
            .open(&binding.common_dir)
            .map_err(io::Error::other)?;
        let base = gix::hash::ObjectId::from_hex(binding.base_commit.as_bytes())
            .map_err(io::Error::other)?;
        for name in [binding.base_ref(), binding.branch()] {
            if let Some(reference) = repo.try_find_reference(&name).map_err(io::Error::other)? {
                // Do not remove a branch the user advanced, or a replaced ref.
                // delete() compares the observed target under the Git ref lock.
                if reference.target() == gix::refs::TargetRef::Object(&base) {
                    reference.delete().map_err(io::Error::other)?;
                }
            }
        }
        remove_directory(&binding.directory)?;
        remove_directory(&allocation.join("checkout"))?;
        remove_file(&allocation.join("checkout-ready"))?;
        if directory_exists(&admin)? {
            for entry in fs::read_dir(&admin)? {
                let entry = entry?;
                if entry.file_name() == ownership::OWNER {
                    continue;
                }
                if entry.file_type()?.is_dir() {
                    remove_dir_all(&entry.path())?;
                } else {
                    remove_file(&entry.path())?;
                }
            }
            ownership::sync(&admin)?;
            remove_file(&admin.join(ownership::OWNER))?;
            remove_empty_dir(&admin)?;
            ownership::sync(admin.parent().expect("worktree admin parent"))?;
        }
        ownership::sync(allocation)
    }
}

pub(super) fn require_live(binding: &Binding) -> io::Result<()> {
    if is_retired(binding)? {
        Err(invalid("worktree allocation is retired"))
    } else {
        Ok(())
    }
}

fn is_retired(binding: &Binding) -> io::Result<bool> {
    let path = binding
        .directory
        .parent()
        .expect("validated layout")
        .join(RETIRED);
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() && fs::read(&path)? == b"retired\n" => Ok(true),
        Ok(_) => Err(invalid("invalid worktree retirement marker")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn directory_exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(true),
        Ok(_) => Err(invalid("owned worktree directory was replaced")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn remove_directory(path: &Path) -> io::Result<()> {
    if directory_exists(path)? {
        remove_dir_all(path)?;
    }
    Ok(())
}

pub(super) fn remove_dir_all(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        #[cfg(windows)]
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            if clear_readonly_tree(path)? {
                match fs::remove_dir_all(path) {
                    Err(retry) if retry.kind() == io::ErrorKind::NotFound => Ok(()),
                    other => other,
                }
            } else {
                Err(error)
            }
        }
        Err(error) => Err(error),
    }
}

fn remove_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        #[cfg(windows)]
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            match clear_readonly_entry(path)? {
                ReadonlyClear::Cleared => match fs::remove_file(path) {
                    Err(retry) if retry.kind() == io::ErrorKind::NotFound => Ok(()),
                    other => other,
                },
                ReadonlyClear::NotFound => Ok(()),
                ReadonlyClear::Unchanged => Err(error),
            }
        }
        Err(error) => Err(error),
    }
}

fn remove_empty_dir(path: &Path) -> io::Result<()> {
    match fs::remove_dir(path) {
        Ok(()) => Ok(()),
        #[cfg(windows)]
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            match clear_readonly_entry(path)? {
                ReadonlyClear::Cleared => fs::remove_dir(path),
                ReadonlyClear::Unchanged | ReadonlyClear::NotFound => Err(error),
            }
        }
        Err(error) => Err(error),
    }
}

#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReadonlyClear {
    Cleared,
    Unchanged,
    NotFound,
}

#[cfg(windows)]
fn is_reparse_point(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
}

#[cfg(windows)]
fn is_shared_hard_link(path: &Path) -> io::Result<bool> {
    use std::{
        fs::OpenOptions,
        mem::MaybeUninit,
        os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    };
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle,
    };
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let mut info = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::zeroed();
    // SAFETY: `file` is a valid open handle and `info` points to writable storage.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, info.as_mut_ptr()) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `GetFileInformationByHandle` succeeded and initialized `info`.
    let info = unsafe { info.assume_init() };
    Ok(info.nNumberOfLinks > 1)
}

#[cfg(windows)]
fn clear_readonly_entry(path: &Path) -> io::Result<ReadonlyClear> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(ReadonlyClear::NotFound);
        }
        Err(error) => return Err(error),
    };
    if is_reparse_point(&meta) || !meta.permissions().readonly() {
        return Ok(ReadonlyClear::Unchanged);
    }
    if !meta.is_dir() {
        // On NTFS, FILE_ATTRIBUTE_READONLY is shared across all hard links to a file.
        match is_shared_hard_link(path) {
            Ok(true) => return Ok(ReadonlyClear::Unchanged),
            Ok(false) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(ReadonlyClear::NotFound);
            }
            Err(error) => return Err(error),
        }
    }
    let mut permissions = meta.permissions();
    #[expect(
        clippy::permissions_set_readonly_false,
        reason = "Windows-only: clears FILE_ATTRIBUTE_READONLY, no POSIX mode bits"
    )]
    permissions.set_readonly(false);
    match fs::set_permissions(path, permissions) {
        Ok(()) => Ok(ReadonlyClear::Cleared),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(ReadonlyClear::NotFound),
        Err(error) => Err(error),
    }
}

#[cfg(windows)]
fn clear_readonly_tree(root: &Path) -> io::Result<bool> {
    // Never follow symlinks or junctions when clearing read-only attributes,
    // or worktree cleanup could mutate files outside the worktree.
    let mut cleared = false;
    let mut stack = vec![root.to_path_buf()];
    while let Some(current) = stack.pop() {
        let meta = match fs::symlink_metadata(&current) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if is_reparse_point(&meta) {
            continue;
        }
        if meta.permissions().readonly() {
            let skip_shared = if !meta.is_dir() {
                match is_shared_hard_link(&current) {
                    Ok(shared) => shared,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                }
            } else {
                false
            };
            if !skip_shared {
                let mut permissions = meta.permissions();
                #[expect(
                    clippy::permissions_set_readonly_false,
                    reason = "Windows-only: clears FILE_ATTRIBUTE_READONLY, no POSIX mode bits"
                )]
                permissions.set_readonly(false);
                match fs::set_permissions(&current, permissions) {
                    Ok(()) => cleared = true,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                }
            }
        }
        if meta.is_dir() {
            let entries = match fs::read_dir(&current) {
                Ok(entries) => entries,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            for entry in entries {
                match entry {
                    Ok(entry) => stack.push(entry.path()),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                }
            }
        }
    }
    Ok(cleared)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::process::Command;

    fn set_readonly(path: &Path, readonly: bool) {
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_readonly(readonly);
        fs::set_permissions(path, perms).unwrap();
    }

    #[test]
    fn clear_readonly_tree_respects_junctions_and_shared_hard_links() {
        let temp = tempfile::tempdir().unwrap();
        let tree = temp.path().join("tree");
        let nested_dir = tree.join("nested");
        fs::create_dir_all(&nested_dir).unwrap();
        let nested_file = nested_dir.join("child.txt");
        fs::write(&nested_file, "child").unwrap();
        set_readonly(&nested_file, true);
        set_readonly(&nested_dir, true);

        let outside_dir = temp.path().join("outside-dir");
        fs::create_dir_all(&outside_dir).unwrap();
        let outside_junction_file = outside_dir.join("keep.txt");
        fs::write(&outside_junction_file, "junction").unwrap();
        set_readonly(&outside_junction_file, true);

        let junction = tree.join("ext-junction");
        let status = Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&junction)
            .arg(&outside_dir)
            .status()
            .unwrap();
        assert!(status.success(), "creating directory junction failed");

        let outside_hardlink = temp.path().join("outside-shared.txt");
        fs::write(&outside_hardlink, "shared").unwrap();
        set_readonly(&outside_hardlink, true);
        let inside_hardlink = tree.join("shared.txt");
        fs::hard_link(&outside_hardlink, &inside_hardlink).unwrap();

        assert!(clear_readonly_tree(&tree).unwrap());
        assert!(!fs::metadata(&nested_file).unwrap().permissions().readonly());
        assert!(!fs::metadata(&nested_dir).unwrap().permissions().readonly());
        assert!(
            fs::metadata(&outside_junction_file)
                .unwrap()
                .permissions()
                .readonly()
        );
        assert!(
            fs::metadata(&outside_hardlink)
                .unwrap()
                .permissions()
                .readonly()
        );
        // No further read-only attributes remain to clear, so retries are avoided.
        assert!(!clear_readonly_tree(&tree).unwrap());

        set_readonly(&outside_junction_file, false);
        set_readonly(&outside_hardlink, false);
    }

    #[test]
    fn clear_readonly_entry_handles_readonly_dir_hard_links_and_not_found() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(
            clear_readonly_entry(&temp.path().join("missing")).unwrap(),
            ReadonlyClear::NotFound
        );

        let ro_dir = temp.path().join("readonly-empty-dir");
        fs::create_dir(&ro_dir).unwrap();
        set_readonly(&ro_dir, true);
        assert_eq!(
            fs::remove_dir(&ro_dir).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        remove_empty_dir(&ro_dir).unwrap();
        assert!(!ro_dir.exists());

        let outside_shared = temp.path().join("shared-a.txt");
        fs::write(&outside_shared, "data").unwrap();
        set_readonly(&outside_shared, true);
        let link = temp.path().join("shared-b.txt");
        fs::hard_link(&outside_shared, &link).unwrap();
        assert_eq!(
            clear_readonly_entry(&link).unwrap(),
            ReadonlyClear::Unchanged
        );
        assert!(
            fs::metadata(&outside_shared)
                .unwrap()
                .permissions()
                .readonly()
        );
        set_readonly(&outside_shared, false);
    }
}
