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

use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

#[cfg(unix)]
const ACTIVE_LOG_NAME: &str = "host.stderr.log";
const BACKUP_LOG_NAME: &str = "host.stderr.log.1";
const TEMP_LOG_NAME: &str = "host.stderr.log.tmp";
const COPY_BUFFER_BYTES: usize = 64 * 1024;

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Host log must be private, regular, singly linked, and stably named",
    )
}

fn is_storage_full(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
    )
}

fn sibling_path(path: &Path, name: &str) -> io::Result<PathBuf> {
    let parent = path.parent().ok_or_else(denied)?;
    Ok(parent.join(name))
}

fn copy_tail(source: &mut File, len: u64, max_bytes: u64, dest: &mut File) -> io::Result<()> {
    let keep = len.min(max_bytes);
    if keep == 0 {
        return Ok(());
    }
    source.seek(SeekFrom::Start(len - keep))?;
    let mut remaining = keep;
    let mut buffer = [0u8; COPY_BUFFER_BYTES];
    while remaining > 0 {
        let want = (remaining as usize).min(buffer.len());
        let read = source.read(&mut buffer[..want])?;
        if read == 0 {
            break;
        }
        dest.write_all(&buffer[..read])?;
        remaining -= read as u64;
    }
    Ok(())
}

pub(super) fn capture_with_limit(path: &Path, max_bytes: u64) -> io::Result<File> {
    let parent = path.parent().ok_or_else(denied)?;
    maka_event_log::root::private_directory(parent)?;
    let _ = bound_existing(path, max_bytes)?;
    open(path, true)?.ok_or_else(denied)
}

pub(super) fn maintain_with_limit(path: &Path, max_bytes: u64) -> io::Result<bool> {
    let active_over = match fs::symlink_metadata(path) {
        Ok(meta) => meta.is_file() && meta.len() >= max_bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error),
    };
    let backup = sibling_path(path, BACKUP_LOG_NAME)?;
    let backup_over = match fs::symlink_metadata(&backup) {
        Ok(meta) => meta.is_file() && meta.len() > max_bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error),
    };
    if !active_over && !backup_over {
        return Ok(false);
    }
    bound_existing(path, max_bytes)
}

pub(super) fn current_bytes(path: &Path) -> (u64, u64) {
    let mut bytes = 0u64;
    let mut files = 0u64;
    for candidate in [
        Some(path.to_path_buf()),
        sibling_path(path, BACKUP_LOG_NAME).ok(),
    ]
    .into_iter()
    .flatten()
    {
        if let Ok(meta) = fs::symlink_metadata(&candidate)
            && meta.is_file()
        {
            let len = meta.len();
            if len > 0 {
                bytes = bytes.saturating_add(len);
                files = files.saturating_add(1);
            }
        }
    }
    (bytes, files)
}

pub(super) fn read(path: &Path) -> io::Result<Option<File>> {
    open(path, false)
}

#[cfg(unix)]
pub(super) fn identity(file: &File) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let metadata = file.metadata()?;
    Ok((metadata.dev(), metadata.ino()))
}

#[cfg(windows)]
pub(super) fn identity(file: &File) -> io::Result<(u64, u64)> {
    let id = maka_event_log::root::windows::file_identity(file)?;
    Ok((id.volume, id.index))
}

#[cfg(unix)]
fn directory(path: &Path) -> io::Result<File> {
    use std::{
        fs::OpenOptions,
        os::unix::fs::{MetadataExt, OpenOptionsExt},
    };
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_dir()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o077 != 0
    {
        return Err(denied());
    }
    Ok(file)
}

#[cfg(unix)]
fn open_in_dir(
    directory: &File,
    parent: &Path,
    basename: &str,
    flags: libc::c_int,
    missing_ok: bool,
) -> io::Result<Option<File>> {
    use std::{
        ffi::CString,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::fs::MetadataExt,
        },
    };
    let name = CString::new(basename).map_err(io::Error::other)?;
    // SAFETY: owned directory FD and NUL-terminated fixed basename; mode is only
    // used for O_CREAT. Relative open pins the checked containing directory.
    let fd = unsafe { libc::openat(directory.as_raw_fd(), name.as_ptr(), flags, 0o600) };
    if fd < 0 {
        let error = io::Error::last_os_error();
        if missing_ok && error.kind() == io::ErrorKind::NotFound {
            stable_directory(directory, parent)?;
            return Ok(None);
        }
        return Err(error);
    }
    // SAFETY: openat returned exactly one new owned FD.
    let file = unsafe { File::from_raw_fd(fd) };
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o077 != 0
        || metadata.nlink() != 1
    {
        return Err(denied());
    }
    let mut named = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: live directory/name and correctly sized output storage.
    if unsafe {
        libc::fstatat(
            directory.as_raw_fd(),
            name.as_ptr(),
            named.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: successful fstatat initialized the entire record.
    let named = unsafe { named.assume_init() };
    // libc's device ID width differs between macOS and Linux.
    #[allow(clippy::unnecessary_cast)]
    let named_device = named.st_dev as u64;
    if (metadata.dev(), metadata.ino()) != (named_device, named.st_ino) {
        return Err(denied());
    }
    stable_directory(directory, parent)?;
    Ok(Some(file))
}

#[cfg(unix)]
fn unlink_in_dir(dir: &File, basename: &str) -> io::Result<()> {
    use std::{ffi::CString, os::fd::AsRawFd};
    let name = CString::new(basename).map_err(io::Error::other)?;
    // SAFETY: owned directory FD and NUL-terminated fixed basename.
    if unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) } != 0 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::NotFound {
            return Err(error);
        }
    }
    Ok(())
}

#[cfg(unix)]
fn write_bounded_backup(
    dir: &File,
    parent: &Path,
    source: &mut File,
    len: u64,
    max_bytes: u64,
) -> io::Result<()> {
    use std::{ffi::CString, os::fd::AsRawFd};
    if max_bytes == 0 {
        unlink_in_dir(dir, BACKUP_LOG_NAME)?;
        return stable_directory(dir, parent);
    }
    unlink_in_dir(dir, TEMP_LOG_NAME)?;
    let temp_flags = libc::O_NOFOLLOW
        | libc::O_NONBLOCK
        | libc::O_CLOEXEC
        | libc::O_WRONLY
        | libc::O_CREAT
        | libc::O_EXCL;
    let mut temp =
        open_in_dir(dir, parent, TEMP_LOG_NAME, temp_flags, false)?.ok_or_else(denied)?;
    let write_result = copy_tail(source, len, max_bytes, &mut temp);
    drop(temp);
    if let Err(error) = write_result {
        let _ = unlink_in_dir(dir, TEMP_LOG_NAME);
        return Err(error);
    }
    let tmp_name = CString::new(TEMP_LOG_NAME).map_err(io::Error::other)?;
    let backup_name = CString::new(BACKUP_LOG_NAME).map_err(io::Error::other)?;
    // SAFETY: owned directory FD and NUL-terminated fixed basenames.
    if unsafe {
        libc::renameat(
            dir.as_raw_fd(),
            tmp_name.as_ptr(),
            dir.as_raw_fd(),
            backup_name.as_ptr(),
        )
    } != 0
    {
        let error = io::Error::last_os_error();
        let _ = unlink_in_dir(dir, TEMP_LOG_NAME);
        return Err(error);
    }
    stable_directory(dir, parent)
}

#[cfg(unix)]
fn bound_existing(path: &Path, max_bytes: u64) -> io::Result<bool> {
    let parent = path.parent().ok_or_else(denied)?;
    let dir = match directory(parent) {
        Ok(dir) => dir,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let rw_flags = libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC | libc::O_RDWR;
    if let Some(mut active) = open_in_dir(&dir, parent, ACTIVE_LOG_NAME, rw_flags, true)? {
        let len = active.metadata()?.len();
        if len >= max_bytes {
            if let Err(error) = write_bounded_backup(&dir, parent, &mut active, len, max_bytes) {
                if is_storage_full(&error) {
                    let _ = unlink_in_dir(&dir, BACKUP_LOG_NAME);
                    active.set_len(0)?;
                    tracing::warn!(
                        "Host log backup skipped because disk is full; active log truncated"
                    );
                    return Ok(true);
                }
                return Err(error);
            }
            active.set_len(0)?;
            return Ok(true);
        }
    }
    let rd_flags = libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC | libc::O_RDONLY;
    if let Some(mut backup) = open_in_dir(&dir, parent, BACKUP_LOG_NAME, rd_flags, true)? {
        let len = backup.metadata()?.len();
        if len > max_bytes {
            if let Err(error) = write_bounded_backup(&dir, parent, &mut backup, len, max_bytes) {
                if is_storage_full(&error) {
                    drop(backup);
                    unlink_in_dir(&dir, BACKUP_LOG_NAME)?;
                    tracing::warn!("Oversize Host log backup removed because disk is full");
                    return Ok(true);
                }
                return Err(error);
            }
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(unix)]
fn open(path: &Path, create: bool) -> io::Result<Option<File>> {
    let parent = path.parent().ok_or_else(denied)?;
    let directory = match directory(parent) {
        Ok(directory) => directory,
        Err(error) if !create && error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let flags = libc::O_NOFOLLOW
        | libc::O_NONBLOCK
        | libc::O_CLOEXEC
        | if create {
            libc::O_WRONLY | libc::O_APPEND | libc::O_CREAT
        } else {
            libc::O_RDONLY
        };
    open_in_dir(&directory, parent, ACTIVE_LOG_NAME, flags, !create)
}

#[cfg(unix)]
pub(super) fn clear(path: &Path) -> io::Result<(u64, u64)> {
    let parent = path.parent().ok_or_else(denied)?;
    let dir = match directory(parent) {
        Ok(dir) => dir,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((0, 0)),
        Err(error) => return Err(error),
    };
    let write_flags = libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC | libc::O_WRONLY;
    let mut reclaimed = 0u64;
    let mut removed = 0u64;
    if let Some(backup) = open_in_dir(&dir, parent, BACKUP_LOG_NAME, write_flags, true)? {
        let len = backup.metadata()?.len();
        backup.set_len(0)?;
        drop(backup);
        unlink_in_dir(&dir, BACKUP_LOG_NAME)?;
        if len > 0 {
            reclaimed = reclaimed.saturating_add(len);
            removed = removed.saturating_add(1);
        }
    }
    let _ = unlink_in_dir(&dir, TEMP_LOG_NAME);
    if let Some(active) = open_in_dir(&dir, parent, ACTIVE_LOG_NAME, write_flags, true)? {
        let len = active.metadata()?.len();
        if len > 0 {
            active.set_len(0)?;
            reclaimed = reclaimed.saturating_add(len);
            removed = removed.saturating_add(1);
        }
    }
    Ok((reclaimed, removed))
}

#[cfg(unix)]
fn stable_directory(file: &File, path: &Path) -> io::Result<()> {
    let named = directory(path)?;
    if identity(file)? != identity(&named)? {
        return Err(denied());
    }
    Ok(())
}

#[cfg(windows)]
fn directory(path: &Path) -> io::Result<File> {
    use maka_event_log::root::windows::{open_nofollow, validate_private};
    let file = open_nofollow(path, false)?;
    validate_private(&file)?;
    if !file.metadata()?.is_dir() {
        return Err(denied());
    }
    Ok(file)
}

#[cfg(windows)]
fn open(path: &Path, create: bool) -> io::Result<Option<File>> {
    use maka_event_log::root::windows::{file_identity, open_nofollow, validate_private};
    let parent = path.parent().ok_or_else(denied)?;
    let parent_handle = match directory(parent) {
        Ok(file) => file,
        Err(error) if !create && error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let opened = if create {
        append(path)
    } else {
        open_nofollow(path, false)
    };
    let file = match opened {
        Ok(file) => file,
        Err(error) if !create && error.kind() == io::ErrorKind::NotFound => {
            if identity(&parent_handle)? != identity(&directory(parent)?)? {
                return Err(denied());
            }
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    validate_private(&file)?;
    let id = file_identity(&file)?;
    if !file.metadata()?.is_file() || id.links != 1 {
        return Err(denied());
    }
    let named = open_nofollow(path, false)?;
    if identity(&file)? != identity(&named)?
        || identity(&parent_handle)? != identity(&directory(parent)?)?
    {
        return Err(denied());
    }
    Ok(Some(file))
}

#[cfg(windows)]
fn open_existing_with_access(path: &Path, desired_access: u32) -> io::Result<Option<File>> {
    use maka_event_log::root::windows::{file_identity, open_nofollow, validate_private};
    use std::{
        os::windows::{ffi::OsStrExt, io::FromRawHandle},
        ptr,
    };
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        Storage::FileSystem::{
            CreateFileW, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, OPEN_EXISTING,
        },
    };
    let parent = path.parent().ok_or_else(denied)?;
    let parent_handle = match directory(parent) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let name: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: NUL-terminated pathname remains live for CreateFileW.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            desired_access,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
            ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::NotFound {
            if identity(&parent_handle)? != identity(&directory(parent)?)? {
                return Err(denied());
            }
            return Ok(None);
        }
        return Err(error);
    }
    // SAFETY: successful CreateFileW transfers one owned handle.
    let initial = unsafe { File::from_raw_handle(handle) };
    let file = match maka_sandbox::windows::inspect_reparse_point(&initial)? {
        maka_sandbox::windows::ReparsePointKind::None => initial,
        maka_sandbox::windows::ReparsePointKind::Disallowed(_) => return Err(denied()),
        maka_sandbox::windows::ReparsePointKind::Transparent(_) => {
            reopen_existing_without_reparse_flag(&name, &initial, desired_access)?
        }
    };
    validate_private(&file)?;
    let id = file_identity(&file)?;
    if !file.metadata()?.is_file() || id.links != 1 {
        return Err(denied());
    }
    let named = open_nofollow(path, false)?;
    if identity(&file)? != identity(&named)?
        || identity(&parent_handle)? != identity(&directory(parent)?)?
    {
        return Err(denied());
    }
    Ok(Some(file))
}

#[cfg(windows)]
fn create_private_temp(path: &Path) -> io::Result<File> {
    use maka_event_log::root::windows::{PrivateSecurity, file_identity, validate_private};
    use std::{
        os::windows::{ffi::OsStrExt, io::FromRawHandle},
        ptr,
    };
    use windows_sys::Win32::{
        Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE},
        Storage::FileSystem::{
            CREATE_ALWAYS, CreateFileW, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
            FILE_SHARE_READ, FILE_SHARE_WRITE,
        },
    };
    let name: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let security = PrivateSecurity::current_account()?;
    // SAFETY: NUL-terminated pathname and private security descriptor remain live for CreateFileW.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            &security.attributes(),
            CREATE_ALWAYS,
            FILE_FLAG_OPEN_REPARSE_POINT,
            ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: successful CreateFileW transfers one owned handle.
    let file = unsafe { File::from_raw_handle(handle) };
    if !matches!(
        maka_sandbox::windows::inspect_reparse_point(&file)?,
        maka_sandbox::windows::ReparsePointKind::None
    ) {
        return Err(denied());
    }
    validate_private(&file)?;
    if !file.metadata()?.is_file() || file_identity(&file)?.links != 1 {
        return Err(denied());
    }
    Ok(file)
}

#[cfg(windows)]
fn stage_bounded_backup(
    path: &Path,
    source: &mut File,
    len: u64,
    max_bytes: u64,
) -> io::Result<Option<PathBuf>> {
    if max_bytes == 0 {
        return Ok(None);
    }
    let temp_path = sibling_path(path, TEMP_LOG_NAME)?;
    let _ = fs::remove_file(&temp_path);
    let mut temp = create_private_temp(&temp_path)?;
    let write_result = copy_tail(source, len, max_bytes, &mut temp);
    drop(temp);
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }
    Ok(Some(temp_path))
}

#[cfg(windows)]
fn publish_bounded_backup(path: &Path, staged: Option<PathBuf>) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MoveFileExW};
    let backup = sibling_path(path, BACKUP_LOG_NAME)?;
    let Some(temp_path) = staged else {
        if let Err(error) = fs::remove_file(&backup)
            && error.kind() != io::ErrorKind::NotFound
        {
            return Err(error);
        }
        return Ok(());
    };
    let from: Vec<u16> = temp_path.as_os_str().encode_wide().chain(Some(0)).collect();
    let to: Vec<u16> = backup.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: both NUL-terminated pathnames remain live for MoveFileExW.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_REPLACE_EXISTING) } == 0 {
        let error = io::Error::last_os_error();
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }
    Ok(())
}

#[cfg(windows)]
fn bound_existing(path: &Path, max_bytes: u64) -> io::Result<bool> {
    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
    let backup_path = sibling_path(path, BACKUP_LOG_NAME)?;
    if let Some(mut active) = open_existing_with_access(path, GENERIC_READ | GENERIC_WRITE)? {
        let len = active.metadata()?.len();
        if len >= max_bytes {
            let staged = stage_bounded_backup(path, &mut active, len, max_bytes)
                .and_then(|staged| publish_bounded_backup(path, staged));
            if let Err(error) = staged {
                if is_storage_full(&error) {
                    let _ = fs::remove_file(&backup_path);
                    active.set_len(0)?;
                    tracing::warn!(
                        "Host log backup skipped because disk is full; active log truncated"
                    );
                    return Ok(true);
                }
                return Err(error);
            }
            active.set_len(0)?;
            return Ok(true);
        }
    }
    if let Some(mut backup) = open_existing_with_access(&backup_path, GENERIC_READ)? {
        let len = backup.metadata()?.len();
        if len > max_bytes {
            // Stage to temp and drop the open backup handle BEFORE MoveFileExW /
            // remove_file so NTFS does not reject replacing an open target.
            let staged = stage_bounded_backup(path, &mut backup, len, max_bytes);
            drop(backup);
            let published = staged.and_then(|staged| publish_bounded_backup(path, staged));
            if let Err(error) = published {
                if is_storage_full(&error) {
                    if let Err(remove_error) = fs::remove_file(&backup_path)
                        && remove_error.kind() != io::ErrorKind::NotFound
                    {
                        return Err(remove_error);
                    }
                    tracing::warn!("Oversize Host log backup removed because disk is full");
                    return Ok(true);
                }
                return Err(error);
            }
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(windows)]
pub(super) fn clear(path: &Path) -> io::Result<(u64, u64)> {
    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
    let mut reclaimed = 0u64;
    let mut removed = 0u64;
    let backup = sibling_path(path, BACKUP_LOG_NAME)?;
    if let Some(existing_backup) = open_existing_with_access(&backup, GENERIC_READ | GENERIC_WRITE)?
    {
        let len = existing_backup.metadata()?.len();
        existing_backup.set_len(0)?;
        drop(existing_backup);
        if let Err(error) = fs::remove_file(&backup)
            && error.kind() != io::ErrorKind::NotFound
        {
            return Err(error);
        }
        if len > 0 {
            reclaimed = reclaimed.saturating_add(len);
            removed = removed.saturating_add(1);
        }
    }
    if let Ok(temp) = sibling_path(path, TEMP_LOG_NAME) {
        let _ = fs::remove_file(&temp);
    }
    if let Some(active) = open_existing_with_access(path, GENERIC_READ | GENERIC_WRITE)? {
        let len = active.metadata()?.len();
        if len > 0 {
            active.set_len(0)?;
            reclaimed = reclaimed.saturating_add(len);
            removed = removed.saturating_add(1);
        }
    }
    Ok((reclaimed, removed))
}

#[cfg(windows)]
fn append(path: &Path) -> io::Result<File> {
    use maka_event_log::root::windows::PrivateSecurity;
    use std::{
        os::windows::{ffi::OsStrExt, io::FromRawHandle},
        ptr,
    };
    use windows_sys::Win32::{
        Foundation::{GENERIC_READ, INVALID_HANDLE_VALUE},
        Storage::FileSystem::{
            CreateFileW, FILE_APPEND_DATA, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
            FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_ALWAYS,
        },
    };
    let name: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let security = PrivateSecurity::current_account()?;
    // SAFETY: owned pathname/private descriptor remain live for CreateFileW;
    // append-only access and shared delete allow readers and replacement.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ | FILE_APPEND_DATA,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            &security.attributes(),
            OPEN_ALWAYS,
            FILE_FLAG_OPEN_REPARSE_POINT,
            ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: successful CreateFileW transfers one owned handle.
    let file = unsafe { File::from_raw_handle(handle) };
    match maka_sandbox::windows::inspect_reparse_point(&file)? {
        maka_sandbox::windows::ReparsePointKind::None => Ok(file),
        maka_sandbox::windows::ReparsePointKind::Disallowed(_) => Err(denied()),
        maka_sandbox::windows::ReparsePointKind::Transparent(_) => {
            reopen_existing_without_reparse_flag(&name, &file, GENERIC_READ | FILE_APPEND_DATA)
        }
    }
}

#[cfg(windows)]
fn reopen_existing_without_reparse_flag(
    name: &[u16],
    initial: &File,
    desired_access: u32,
) -> io::Result<File> {
    use std::{os::windows::io::FromRawHandle, ptr};
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        Storage::FileSystem::{
            CreateFileW, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        },
    };
    // SAFETY: NUL-terminated pathname remains live for CreateFileW.
    let reopened_handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            desired_access,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        )
    };
    if reopened_handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: successful CreateFileW transfers one owned handle.
    let reopened = unsafe { File::from_raw_handle(reopened_handle) };
    if maka_event_log::root::windows::file_identity(&reopened)?
        != maka_event_log::root::windows::file_identity(initial)?
    {
        return Err(denied());
    }
    Ok(reopened)
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use std::{
        io::{Read, Write},
        os::windows::ffi::OsStrExt,
    };

    #[test]
    fn wof_compressed_log_appends_and_reopen_checks_identity() {
        let dir = tempfile::tempdir().unwrap();
        let private = dir.path().join("private");
        maka_event_log::root::private_directory(&private).unwrap();
        let log_path = private.join("host.stderr.log");
        let initial_payload = "initial-host-log-line\n".repeat(512);
        {
            let mut file = capture_with_limit(&log_path, crate::logs::MAX_CAPTURE_BYTES).unwrap();
            file.write_all(initial_payload.as_bytes()).unwrap();
        }

        let compact = std::process::Command::new("compact.exe")
            .args(["/c", "/f", "/exe:xpress4k"])
            .arg(&log_path)
            .output()
            .unwrap();
        assert!(compact.status.success(), "{compact:?}");

        {
            let mut file = capture_with_limit(&log_path, crate::logs::MAX_CAPTURE_BYTES).unwrap();
            file.write_all(b"appended-tail\n").unwrap();
        }
        let mut reader = read(&log_path).unwrap().unwrap();
        let mut content = String::new();
        reader.read_to_string(&mut content).unwrap();
        assert_eq!(content, format!("{initial_payload}appended-tail\n"));

        let other = private.join("other.log");
        std::fs::write(&other, b"other").unwrap();
        let initial = append(&log_path).unwrap();
        let log_wide: Vec<u16> = log_path.as_os_str().encode_wide().chain(Some(0)).collect();
        let other_wide: Vec<u16> = other.as_os_str().encode_wide().chain(Some(0)).collect();

        let mut reopened = reopen_existing_without_reparse_flag(
            &log_wide,
            &initial,
            windows_sys::Win32::Foundation::GENERIC_READ
                | windows_sys::Win32::Storage::FileSystem::FILE_APPEND_DATA,
        )
        .unwrap();
        reopened.write_all(b"reopened-tail\n").unwrap();
        assert_eq!(
            reopen_existing_without_reparse_flag(
                &other_wide,
                &initial,
                windows_sys::Win32::Foundation::GENERIC_READ
                    | windows_sys::Win32::Storage::FileSystem::FILE_APPEND_DATA,
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::PermissionDenied
        );
    }
}
