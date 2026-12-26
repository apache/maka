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

//! Windows account, ACL and token isolation primitives. They do not authorize
//! execution; provisioning and native launch must share one resource owner.
mod account;
mod group;
pub use group::ReadGroup;
mod credential;
mod desktop;
pub use desktop::{Desktop, DesktopTransfer};
mod job;
pub use job::{ExecutionJob, ensure_drained, job_name, stop_preparation};
mod network;
pub use account::{Account, AccountId};
pub use credential::{Credential, Password};
mod token;
pub use network::{AccountNetwork, NetworkRules};
pub use token::{WriteCapability, WriteToken};
pub mod acl;
pub mod mxc;

use std::{ffi::c_void, io};
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;

fn sid(text: &str) -> io::Result<LocalMemory> {
    if text.contains('\0') {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid SID"));
    }
    let text: Vec<_> = text.encode_utf16().chain(Some(0)).collect();
    let mut value = std::ptr::null_mut();
    // SAFETY: terminated input and writable output; Windows validates the SID.
    if unsafe { ConvertStringSidToSidW(text.as_ptr(), &mut value) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(LocalMemory(value))
}

fn checked(status: u32) -> io::Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    }
}

struct LocalMemory(*mut c_void);
impl Drop for LocalMemory {
    fn drop(&mut self) {
        // SAFETY: this allocation came from a LocalAlloc-backed Windows API.
        unsafe {
            LocalFree(self.0);
        }
    }
}

pub fn file_identity(
    file: &impl std::os::windows::io::AsHandle,
) -> io::Result<windows_sys::Win32::Storage::FileSystem::FILE_ID_INFO> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
    };
    let mut identity = FILE_ID_INFO::default();
    // SAFETY: the held handle remains live and the output matches FileIdInfo.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_handle().as_raw_handle(),
            FileIdInfo,
            (&mut identity as *mut FILE_ID_INFO).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(identity)
}

const IO_REPARSE_TAG_DEDUP: u32 = 0x8000_0013;
const IO_REPARSE_TAG_WOF: u32 = 0x8000_0017;
const IO_REPARSE_TAG_CLOUD: u32 = 0x9000_001A;
const IO_REPARSE_TAG_CLOUD_MASK: u32 = 0x0000_F000;
const IO_REPARSE_TAG_PROJFS: u32 = 0x9000_001C;

/// Classification of a Windows handle's reparse-point state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReparsePointKind {
    /// Ordinary object without `FILE_ATTRIBUTE_REPARSE_POINT`.
    None,
    /// Transparent Microsoft storage/sync filter (`CLOUD*`, `WOF`, `DEDUP`,
    /// `PROJFS`) that does not redirect path resolution to another target.
    Transparent(u32),
    /// Any other reparse point (symlinks, junctions, mount points,
    /// `AppExecLink`, DFS, WSL special files, or unknown tags).
    Disallowed(u32),
}

/// Fail-closed allowlist for Microsoft non-surrogate filesystem storage/sync
/// filters that do not redirect namespace resolution.
pub fn is_transparent_reparse_tag(tag: u32) -> bool {
    matches!(
        tag,
        IO_REPARSE_TAG_WOF | IO_REPARSE_TAG_DEDUP | IO_REPARSE_TAG_PROJFS
    ) || (tag & !IO_REPARSE_TAG_CLOUD_MASK) == IO_REPARSE_TAG_CLOUD
}

/// Inspects a held Windows `File` handle (carrying `FILE_READ_ATTRIBUTES`) to
/// distinguish transparent storage/sync filters from disallowed reparse points.
pub fn inspect_reparse_point(file: &std::fs::File) -> io::Result<ReparsePointKind> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO, FileAttributeTagInfo,
        GetFileInformationByHandleEx,
    };
    let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
    // SAFETY: the held handle remains live and the output matches FileAttributeTagInfo.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileAttributeTagInfo,
            (&mut info as *mut FILE_ATTRIBUTE_TAG_INFO).cast(),
            size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    if info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
        return Ok(ReparsePointKind::None);
    }
    if is_transparent_reparse_tag(info.ReparseTag) {
        Ok(ReparsePointKind::Transparent(info.ReparseTag))
    } else {
        Ok(ReparsePointKind::Disallowed(info.ReparseTag))
    }
}

/// Returns `true` when `file` is a reparse point outside the transparent
/// storage/sync filter allowlist.
pub fn is_disallowed_reparse_point(file: &std::fs::File) -> io::Result<bool> {
    Ok(matches!(
        inspect_reparse_point(file)?,
        ReparsePointKind::Disallowed(_)
    ))
}

#[cfg(test)]
mod reparse_tests {
    use super::*;
    use std::{fs::OpenOptions, os::windows::fs::OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    #[test]
    fn transparent_reparse_tag_allowlist_is_fail_closed() {
        assert!(is_transparent_reparse_tag(IO_REPARSE_TAG_WOF));
        assert!(is_transparent_reparse_tag(IO_REPARSE_TAG_DEDUP));
        assert!(is_transparent_reparse_tag(IO_REPARSE_TAG_PROJFS));
        for nibble in 0u32..=0xF {
            assert!(is_transparent_reparse_tag(
                IO_REPARSE_TAG_CLOUD | (nibble << 12)
            ));
        }

        // Name surrogates (symlinks, junctions, WSL symlinks) must be rejected.
        assert!(!is_transparent_reparse_tag(0xA000_0003)); // IO_REPARSE_TAG_MOUNT_POINT
        assert!(!is_transparent_reparse_tag(0xA000_000C)); // IO_REPARSE_TAG_SYMLINK
        assert!(!is_transparent_reparse_tag(0xA000_0019)); // IO_REPARSE_TAG_GLOBAL_REPARSE
        assert!(!is_transparent_reparse_tag(0xA000_001D)); // IO_REPARSE_TAG_LX_SYMLINK
        assert!(!is_transparent_reparse_tag(0xA000_0022)); // IO_REPARSE_TAG_PROJFS_TOMBSTONE

        // Non-surrogate redirectors, special files, and unknown/third-party tags must be rejected.
        assert!(!is_transparent_reparse_tag(0x8000_001B)); // IO_REPARSE_TAG_APPEXECLINK
        assert!(!is_transparent_reparse_tag(0x8000_000A)); // IO_REPARSE_TAG_DFS
        assert!(!is_transparent_reparse_tag(0x8000_0012)); // IO_REPARSE_TAG_DFSR
        assert!(!is_transparent_reparse_tag(0x8000_0023)); // IO_REPARSE_TAG_AF_UNIX
        assert!(!is_transparent_reparse_tag(0x8000_0024)); // IO_REPARSE_TAG_LX_FIFO
        assert!(!is_transparent_reparse_tag(0x8000_0018)); // IO_REPARSE_TAG_WCI
        assert!(!is_transparent_reparse_tag(0x0000_0000));
        assert!(!is_transparent_reparse_tag(0x0000_0042)); // non-Microsoft tag
    }

    #[test]
    fn inspect_reparse_point_distinguishes_ordinary_entries_and_junctions() {
        let dir = tempfile::tempdir().unwrap();
        let regular_file = dir.path().join("file.txt");
        let target = dir.path().join("target");
        let junction = dir.path().join("link");
        std::fs::write(&regular_file, b"ok").unwrap();
        std::fs::create_dir(&target).unwrap();

        let status = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&junction)
            .arg(&target)
            .status()
            .unwrap();
        assert!(status.success());

        let open_pin = |path: &std::path::Path| {
            OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(path)
                .unwrap()
        };

        let file = open_pin(&regular_file);
        assert_eq!(
            inspect_reparse_point(&file).unwrap(),
            ReparsePointKind::None
        );
        assert!(!is_disallowed_reparse_point(&file).unwrap());

        let ordinary = open_pin(&target);
        assert_eq!(
            inspect_reparse_point(&ordinary).unwrap(),
            ReparsePointKind::None
        );
        assert!(!is_disallowed_reparse_point(&ordinary).unwrap());

        let link = open_pin(&junction);
        assert_eq!(
            inspect_reparse_point(&link).unwrap(),
            ReparsePointKind::Disallowed(0xA000_0003)
        );
        assert!(is_disallowed_reparse_point(&link).unwrap());
    }
}
