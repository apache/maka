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

use crate::windows::file_identity as identity;
use serde::{Deserialize, Serialize};
use std::{
    fs::{File, OpenOptions},
    io,
    mem::size_of,
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle},
    },
    path::Path,
    ptr,
};
use uuid::Uuid;
use windows_sys::Win32::{Foundation::INVALID_HANDLE_VALUE, Storage::FileSystem::*};

/// Durable ACL target identity, not a pathname. Recovery reopens the original
/// object after rename and never revokes permissions on a replacement at its
/// former path. Only local volumes supporting persistent file IDs are admitted.
#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Target {
    volume: Uuid,
    serial: u64,
    file: [u8; 16],
}

pub enum Removal {
    Removed,
    InUse,
    Preserved,
    VolumeOffline,
}

pub enum Reopen {
    Open(File),
    Deleted,
    VolumeOffline,
}

impl Target {
    pub fn volume(&self) -> Uuid {
        self.volume
    }

    pub fn capture(path: &Path) -> io::Result<(Self, File)> {
        Self::capture_shared(
            path,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES,
        )
    }

    /// Pin a protection boundary against rename/deletion until native execution
    /// settles. Independent executions may retain their own read-shared pins.
    pub fn pin(path: &Path) -> io::Result<(Self, File)> {
        Self::capture_shared(
            path,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES,
        )
    }

    /// Pin a native filesystem boundary without acquiring ACL mutation rights.
    pub fn pin_read(path: &Path) -> io::Result<(Self, File)> {
        Self::capture_shared(
            path,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            READ_CONTROL | FILE_READ_ATTRIBUTES,
        )
    }

    fn capture_shared(
        path: &Path,
        share: FILE_SHARE_MODE,
        access: FILE_ACCESS_RIGHTS,
    ) -> io::Result<(Self, File)> {
        crate::path::validate(path).map_err(io::Error::other)?;
        let file = OpenOptions::new()
            .access_mode(access)
            .share_mode(share)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        reject_reparse(&file)?;
        let info = identity(&file)?;
        let opened = final_name(&file, VOLUME_NAME_DOS)?;
        let opened =
            crate::path::policy_path_from_resolved(Path::new(&opened)).map_err(io::Error::other)?;
        if !crate::path::compare(path, &opened).is_eq() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "ACL target changed or contains an unresolved alias",
            ));
        }
        let target = Self {
            volume: volume_from_handle(&file)?,
            serial: info.VolumeSerialNumber,
            file: info.FileId.Identifier,
        };
        // A file-ID query alone does not prove that this filesystem supports
        // reopening it. Establish that while the original object is still live.
        if target
            .reopen_shared(
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            )?
            .is_none()
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "filesystem cannot recover this object's persistent identity",
            ));
        }
        Ok((target, file))
    }

    /// Capture the durable identity of an already held handle without reopening by path.
    pub fn capture_handle(file: &File) -> io::Result<Self> {
        reject_reparse(file)?;
        let info = identity(file)?;
        let target = Self {
            volume: volume_from_handle(file)?,
            serial: info.VolumeSerialNumber,
            file: info.FileId.Identifier,
        };
        if target
            .reopen_shared(
                FILE_READ_ATTRIBUTES | READ_CONTROL,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            )?
            .is_none()
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "filesystem cannot recover this object's persistent identity",
            ));
        }
        Ok(target)
    }

    /// None means the object has been deleted, not that its volume is offline.
    /// Missing/inaccessible volumes remain errors so the journal stays intact.
    pub fn reopen(&self) -> io::Result<Option<File>> {
        self.reopen_shared(
            READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        )
    }

    pub fn reopen_read_if_online(&self) -> io::Result<Reopen> {
        self.reopen_if_online(
            FILE_READ_ATTRIBUTES | READ_CONTROL,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        )
    }

    /// Remove only the original empty synthetic object. Exclusive write/delete
    /// sharing prevents a concurrent writer from adding data after inspection.
    /// Never recursively deletes, follows a replacement pathname, or removes an
    /// object another execution still pins.
    pub fn remove_empty(&self) -> io::Result<Removal> {
        let pinned = match self.reopen_if_online(
            FILE_READ_ATTRIBUTES | READ_CONTROL,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        ) {
            Ok(Reopen::Open(file)) => file,
            Ok(Reopen::Deleted) => return Ok(Removal::Removed),
            Ok(Reopen::VolumeOffline) => return Ok(Removal::VolumeOffline),
            Err(error) if error.raw_os_error() == Some(32) => return Ok(Removal::InUse),
            Err(error) => return Err(error),
        };
        // Windows rejects disposition changes on an open-by-ID handle. Resolve
        // its current name, then pin that name for deletion and compare IDs.
        // A rename/replacement during this transition is never adopted.
        let name = match final_name(&pinned, VOLUME_NAME_GUID) {
            Ok(name) => name,
            Err(error) if is_device_offline(&error) => return Ok(Removal::VolumeOffline),
            Err(error) => return Err(error),
        };
        let file = match OpenOptions::new()
            .access_mode(DELETE | FILE_READ_ATTRIBUTES | READ_CONTROL)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(name)
        {
            Ok(file) => file,
            Err(error) if is_device_offline(&error) => return Ok(Removal::VolumeOffline),
            Err(error)
                if error.raw_os_error() == Some(32) || error.kind() == io::ErrorKind::NotFound =>
            {
                return Ok(Removal::InUse);
            }
            Err(error) => return Err(error),
        };
        if let Err(error) = reject_reparse(&file) {
            return if is_device_offline(&error) {
                Ok(Removal::VolumeOffline)
            } else {
                Err(error)
            };
        }
        let current = match identity(&file) {
            Ok(info) => info,
            Err(error) if is_device_offline(&error) => return Ok(Removal::VolumeOffline),
            Err(error) => return Err(error),
        };
        if current.VolumeSerialNumber != self.serial || current.FileId.Identifier != self.file {
            return Ok(Removal::InUse);
        }
        let metadata = match file.metadata() {
            Ok(metadata) => metadata,
            Err(error) if is_device_offline(&error) => return Ok(Removal::VolumeOffline),
            Err(error) => return Err(error),
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            let error = io::Error::last_os_error();
            return if is_device_offline(&error) {
                Ok(Removal::VolumeOffline)
            } else {
                Err(error)
            };
        }
        if metadata.is_file() && (metadata.len() != 0 || info.nNumberOfLinks != 1) {
            return Ok(Removal::Preserved);
        }
        let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        if unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                (&disposition as *const FILE_DISPOSITION_INFO).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        } == 0
        {
            let error = io::Error::last_os_error();
            if is_device_offline(&error) {
                return Ok(Removal::VolumeOffline);
            }
            return match error.raw_os_error() {
                Some(32) => Ok(Removal::InUse),
                Some(145) => Ok(Removal::Preserved),
                _ => Err(error),
            };
        }
        drop(file);
        drop(pinned);
        Ok(Removal::Removed)
    }

    fn reopen_shared(&self, access: u32, share: FILE_SHARE_MODE) -> io::Result<Option<File>> {
        let volume = open(
            Path::new(&format!(r"\\?\Volume{{{}}}\", self.volume)),
            FILE_READ_ATTRIBUTES,
        )?;
        self.reopen_from_volume(&volume, access, share)
    }

    fn reopen_if_online(&self, access: u32, share: FILE_SHARE_MODE) -> io::Result<Reopen> {
        let volume = match open(
            Path::new(&format!(r"\\?\Volume{{{}}}\", self.volume)),
            FILE_READ_ATTRIBUTES,
        ) {
            Ok(volume) => volume,
            Err(error) if is_volume_root_offline(&error) => return Ok(Reopen::VolumeOffline),
            Err(error) => return Err(error),
        };
        match self.reopen_from_volume(&volume, access, share) {
            Ok(Some(file)) => Ok(Reopen::Open(file)),
            Ok(None) => Ok(Reopen::Deleted),
            Err(error) if is_device_offline(&error) => Ok(Reopen::VolumeOffline),
            Err(error) => Err(error),
        }
    }

    fn reopen_from_volume(
        &self,
        volume: &File,
        access: u32,
        share: FILE_SHARE_MODE,
    ) -> io::Result<Option<File>> {
        if identity(volume)?.VolumeSerialNumber != self.serial {
            return Err(io::Error::other("ACL recovery volume identity changed"));
        }
        let descriptor = FILE_ID_DESCRIPTOR {
            dwSize: size_of::<FILE_ID_DESCRIPTOR>() as u32,
            Type: ExtendedFileIdType,
            Anonymous: FILE_ID_DESCRIPTOR_0 {
                ExtendedFileId: FILE_ID_128 {
                    Identifier: self.file,
                },
            },
        };
        let handle = unsafe {
            OpenFileById(
                volume.as_raw_handle(),
                &descriptor,
                access,
                share,
                ptr::null(),
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            let error = io::Error::last_os_error();
            // NTFS reports a deleted file reference as INVALID_PARAMETER,
            // including for its 64-bit form. Capture already verified this
            // descriptor against a live object; volume errors were checked
            // separately above. Never apply this classification to path opens.
            return if error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(87) {
                Ok(None)
            } else {
                Err(error)
            };
        }
        let file = unsafe { File::from_raw_handle(handle) };
        reject_reparse(&file)?;
        let info = identity(&file)?;
        if info.VolumeSerialNumber != self.serial || info.FileId.Identifier != self.file {
            return Err(io::Error::other("ACL recovery object identity changed"));
        }
        Ok(Some(file))
    }
}

fn volume_from_handle(file: &File) -> io::Result<Uuid> {
    let path = final_name(file, VOLUME_NAME_GUID)?;
    path.strip_prefix(r"\\?\Volume{")
        .and_then(|rest| rest.split_once(r"}\"))
        .and_then(|(id, _)| id.parse().ok())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "ACL recovery requires a local volume identity",
            )
        })
}

pub fn is_device_offline(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(20 | 21 | 55 | 1005 | 1006 | 1110 | 1112 | 1167 | 1617)
    )
}

fn is_volume_root_offline(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(2 | 3 | 15)) || is_device_offline(error)
}

fn open(path: &Path, access: u32) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(access)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}
fn reject_reparse(file: &File) -> io::Result<()> {
    if crate::windows::is_disallowed_reparse_point(file)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "ACL target is a reparse point",
        ));
    }
    Ok(())
}

const FINAL_NAME_STACK_LEN: usize = 512;
const FINAL_NAME_MAX_LEN: usize = 32_768;

fn final_name(file: &File, flags: GETFINALPATHNAMEBYHANDLE_FLAGS) -> io::Result<String> {
    let mut stack = [0u16; FINAL_NAME_STACK_LEN];
    // SAFETY: `file` is a live handle and `stack` is writable for `stack.len()` UTF-16 code units.
    let mut length = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            stack.as_mut_ptr(),
            stack.len() as u32,
            flags,
        )
    } as usize;
    if length == 0 {
        return Err(io::Error::last_os_error());
    }
    if length < stack.len() {
        return String::from_utf16(&stack[..length]).map_err(io::Error::other);
    }
    loop {
        if length > FINAL_NAME_MAX_LEN {
            return Err(io::Error::other("ACL target path exceeds Windows limit"));
        }
        let mut heap = vec![0u16; length];
        // SAFETY: `file` is a live handle and `heap` is writable for `heap.len()` UTF-16 code units.
        length = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                heap.as_mut_ptr(),
                heap.len() as u32,
                flags,
            )
        } as usize;
        if length == 0 {
            return Err(io::Error::last_os_error());
        }
        if length < heap.len() {
            return String::from_utf16(&heap[..length]).map_err(io::Error::other);
        }
        if length == heap.len() {
            return Err(io::Error::other("ACL target path exceeds Windows limit"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_identity_survives_rename_and_does_not_adopt_a_replacement_or_deleted_id() {
        let directory = tempfile::tempdir().unwrap();
        let resolved = directory.path().canonicalize().unwrap();
        let root = crate::path::policy_path_from_resolved(&resolved).unwrap();
        for is_directory in [false, true] {
            let original = root.join(if is_directory { "directory" } else { "file" });
            if is_directory {
                std::fs::create_dir(&original).unwrap();
            } else {
                std::fs::write(&original, []).unwrap();
            }
            let (target, file) = Target::capture(&original).unwrap();
            drop(file);
            let moved = original.with_extension("moved");
            std::fs::rename(&original, &moved).unwrap();
            std::fs::write(&original, "replacement").unwrap();
            assert!(target.reopen().unwrap().is_some());
            assert!(matches!(target.remove_empty().unwrap(), Removal::Removed));
            assert!(!moved.exists());
            assert_eq!(std::fs::read_to_string(&original).unwrap(), "replacement");
            assert!(
                target.reopen().unwrap().is_none(),
                "deleted identity must not be recovered"
            );
        }
    }

    #[test]
    fn capture_handle_matches_capture_and_offline_volume_keeps_reopen_strict() {
        let directory = tempfile::tempdir().unwrap();
        let resolved = directory.path().canonicalize().unwrap();
        let root = crate::path::policy_path_from_resolved(&resolved).unwrap();
        for is_directory in [false, true] {
            let path = root.join(if is_directory { "dir" } else { "file" });
            if is_directory {
                std::fs::create_dir(&path).unwrap();
            } else {
                std::fs::write(&path, []).unwrap();
            }
            let (captured, pinned) = Target::capture(&path).unwrap();
            drop(pinned);
            let handle = OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES | READ_CONTROL)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&path)
                .unwrap();
            assert_eq!(Target::capture_handle(&handle).unwrap(), captured);
        }

        let offline = Target {
            volume: Uuid::new_v4(),
            serial: 0,
            file: [1; 16],
        };
        assert!(matches!(
            offline.remove_empty().unwrap(),
            Removal::VolumeOffline
        ));
        assert!(matches!(
            offline.reopen_read_if_online().unwrap(),
            Reopen::VolumeOffline
        ));
        assert!(offline.reopen().is_err());
    }

    #[test]
    fn final_name_and_target_handle_ordinary_and_long_paths_beyond_stack_buffer() {
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let directory = tempfile::tempdir().unwrap();
        let verbatim_root = directory.path().canonicalize().unwrap();
        let root = crate::path::policy_path_from_resolved(&verbatim_root).unwrap();

        let ordinary = root.join("ordinary.txt");
        std::fs::write(&ordinary, []).unwrap();
        let (ordinary_target, ordinary_pin) = Target::pin_read(&ordinary).unwrap();
        let ordinary_dos = final_name(&ordinary_pin, VOLUME_NAME_DOS).unwrap();
        assert!(ordinary_dos.encode_utf16().count() < FINAL_NAME_STACK_LEN);
        assert!(
            crate::path::compare(
                &ordinary,
                &crate::path::policy_path_from_resolved(Path::new(&ordinary_dos)).unwrap()
            )
            .is_eq()
        );
        assert!(
            final_name(&ordinary_pin, VOLUME_NAME_GUID)
                .unwrap()
                .starts_with(r"\\?\Volume{")
        );
        drop(ordinary_pin);
        assert!(matches!(
            ordinary_target.reopen_read_if_online().unwrap(),
            Reopen::Open(_)
        ));

        let nested_root = verbatim_root.join("long");
        let _cleanup = Cleanup(nested_root.clone());
        let mut long_dir = nested_root;
        let segment = "s".repeat(64);
        while long_dir.as_os_str().len() <= FINAL_NAME_STACK_LEN + 32 {
            long_dir.push(&segment);
        }
        std::fs::create_dir_all(&long_dir).unwrap();
        let long_file = long_dir.join("leaf.txt");
        std::fs::write(&long_file, []).unwrap();

        for path in [&long_file, &long_dir] {
            let handle = OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES | READ_CONTROL)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(path)
                .unwrap();
            let dos = final_name(&handle, VOLUME_NAME_DOS).unwrap();
            let guid = final_name(&handle, VOLUME_NAME_GUID).unwrap();
            assert!(dos.encode_utf16().count() > FINAL_NAME_STACK_LEN);
            assert!(guid.encode_utf16().count() > FINAL_NAME_STACK_LEN);
            assert!(guid.starts_with(r"\\?\Volume{"));
            assert!(
                crate::path::compare(
                    &crate::path::policy_path_from_resolved(path).unwrap(),
                    &crate::path::policy_path_from_resolved(Path::new(&dos)).unwrap()
                )
                .is_eq()
            );

            let target = Target::capture_handle(&handle).unwrap();
            drop(handle);
            assert!(matches!(
                target.reopen_read_if_online().unwrap(),
                Reopen::Open(_)
            ));
            assert!(matches!(target.remove_empty().unwrap(), Removal::Removed));
        }
    }
}
