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

use super::{Instance, LinuxHostIdentity, LinuxOrigin, ProcessIdentity, Status, unobservable};
use std::{
    fmt::Write,
    fs,
    io::{self, Read},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
};

const ZFS_SUPER_MAGIC: u64 = 0x2fc1_2fc1;
const EXT4_SUPER_MAGIC: u64 = 0x0000_ef53;
const XFS_SUPER_MAGIC: u64 = 0x5846_5342;
const BTRFS_SUPER_MAGIC: u64 = 0x9123_683e;
const F2FS_SUPER_MAGIC: u64 = 0xf2f5_2010;
const BCACHEFS_SUPER_MAGIC: u64 = 0xca45_1a4e;

const _: () = assert!(size_of::<libc::fsid_t>() == size_of::<[u32; 2]>());

pub(super) fn capture(pid: u32) -> io::Result<ProcessIdentity> {
    let origin = origin()?;
    let handle = open(pid)?.ok_or_else(|| io::Error::from_raw_os_error(libc::ESRCH))?;
    let first = start(pid)?;
    let second = start(pid)?;
    if first != second || exited(&handle)? || origin != self::origin()? {
        return Err(unobservable(
            "process or probe origin changed during capture",
        ));
    }
    Ok(ProcessIdentity {
        pid,
        instance: Instance::Linux {
            origin,
            start_ticks: first,
        },
    })
}

pub(super) fn observe(identity: &ProcessIdentity) -> io::Result<Status> {
    let Instance::Linux {
        origin: expected_origin,
        start_ticks,
    } = &identity.instance
    else {
        return Err(unobservable("process identity belongs to another platform"));
    };
    let current = origin()?;
    if current.boot_id != expected_origin.boot_id {
        if expected_origin.host.is_some() && expected_origin.host == current.host {
            let after = origin()?;
            if after.boot_id != current.boot_id || after.host != current.host {
                return Err(unobservable("probe origin changed during observation"));
            }
            return Ok(Status::Gone);
        }
        return Err(unobservable(
            "process identity belongs to another boot or PID namespace",
        ));
    }
    if current.pid_namespace_device != expected_origin.pid_namespace_device
        || current.pid_namespace_inode != expected_origin.pid_namespace_inode
    {
        return Err(unobservable(
            "process identity belongs to another PID namespace",
        ));
    }
    let result = inspect(identity.pid, *start_ticks);
    let after = origin()?;
    if after.boot_id != expected_origin.boot_id
        || after.pid_namespace_device != expected_origin.pid_namespace_device
        || after.pid_namespace_inode != expected_origin.pid_namespace_inode
    {
        return Err(unobservable("probe origin changed during observation"));
    }
    result
}

fn inspect(pid: u32, expected: u64) -> io::Result<Status> {
    let Some(handle) = open(pid)? else {
        return Ok(Status::Gone);
    };
    // Never treat /proc ENOENT alone as absence: hidepid can conceal a live PID.
    let first = start(pid)?;
    let second = start(pid)?;
    if first != expected || second != expected || exited(&handle)? {
        return Ok(Status::Gone);
    }
    Ok(Status::Alive)
}

fn open(pid: u32) -> io::Result<Option<OwnedFd>> {
    // SAFETY: pidfd_open takes integer arguments and returns a fresh owned fd.
    // Unlike /proc visibility, ESRCH here refers to this actual PID namespace.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(libc::ESRCH) {
            Ok(None)
        } else {
            Err(error)
        };
    }
    // SAFETY: successful pidfd_open transfers this descriptor exactly once.
    Ok(Some(unsafe { OwnedFd::from_raw_fd(fd as i32) }))
}

fn exited(handle: &OwnedFd) -> io::Result<bool> {
    let mut fd = libc::pollfd {
        fd: handle.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: a valid pollfd referring to our owned handle; zero timeout is read-only.
    let result = unsafe { libc::poll(&mut fd, 1, 0) };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    if fd.revents & (libc::POLLERR | libc::POLLNVAL) != 0 {
        return Err(unobservable("pidfd could not be queried"));
    }
    Ok(fd.revents & (libc::POLLIN | libc::POLLHUP) != 0)
}

fn origin() -> io::Result<LinuxOrigin> {
    // Confirm /proc is kernel procfs, not a copied directory of descriptors.
    // SAFETY: zero is valid for statfs; valid NUL pathname and writable record.
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(c"/proc".as_ptr(), &mut stat) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if stat.f_type as u64 != libc::PROC_SUPER_MAGIC as u64 {
        return Err(unobservable("process probe is not kernel procfs"));
    }
    let self_pid = fs::read_link("/proc/self")?;
    if self_pid.to_str() != Some(std::process::id().to_string().as_str()) {
        return Err(unobservable(
            "procfs PID view differs from the caller PID namespace",
        ));
    }
    let namespace = fs::metadata("/proc/self/ns/pid")?;
    // NSpid is relative to the namespace of the procfs mount. One entry means
    // this mount and pidfd_open use the same PID view; a parent mount lists more.
    // Only read our own status, so ordinary users need no access to PID 1.
    let status = fs::read_to_string("/proc/self/status")?;
    let mut pids = status
        .lines()
        .find_map(|line| line.strip_prefix("NSpid:"))
        .ok_or_else(|| unobservable("procfs does not expose its PID namespace view"))?
        .split_ascii_whitespace();
    let pid = pids.next().and_then(|pid| pid.parse::<u32>().ok());
    if pid != Some(std::process::id()) || pids.next().is_some() {
        return Err(unobservable("procfs is mounted for another PID namespace"));
    }
    let boot_id = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    let boot_id = boot_id.trim();
    if boot_id.len() != 36
        || !boot_id.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
    {
        return Err(unobservable("invalid kernel boot ID"));
    }
    Ok(LinuxOrigin {
        boot_id: boot_id.to_owned(),
        pid_namespace_device: namespace.dev(),
        pid_namespace_inode: namespace.ino(),
        host: host_identity(),
    })
}

fn host_identity() -> Option<LinuxHostIdentity> {
    let (file, machine_id) = if let Some((file, machine_id)) = read_machine_id() {
        (file, Some(machine_id))
    } else {
        (fs::File::open("/").ok()?, None)
    };
    let (filesystem_type, volume_id) = persistent_volume_identity(&file)?;
    Some(LinuxHostIdentity {
        machine_id,
        filesystem_type,
        volume_id,
    })
}

fn read_machine_id() -> Option<(fs::File, String)> {
    let file = fs::File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open("/etc/machine-id")
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut raw = String::new();
    (&file).take(65).read_to_string(&mut raw).ok()?;
    if raw.len() > 64 {
        return None;
    }
    Some((file, parse_machine_id(&raw)?))
}

fn parse_machine_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() != 32
        || !trimmed
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        || trimmed.bytes().all(|byte| byte == b'0')
    {
        return None;
    }
    Some(trimmed.to_owned())
}

fn persistent_volume_identity(file: &fs::File) -> Option<(u64, String)> {
    // SAFETY: zero is valid for statfs; `file` is a valid open fd and `stat` is writable.
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatfs(file.as_raw_fd(), &mut stat) } != 0 {
        return None;
    }
    #[cfg(target_pointer_width = "32")]
    let filesystem_type = u64::from(stat.f_type as u32);
    #[cfg(not(target_pointer_width = "32"))]
    let filesystem_type = u64::try_from(stat.f_type).ok()?;
    let volume_id = match volume_probe(filesystem_type)? {
        VolumeProbe::Fsid => {
            // SAFETY: Linux fsid_t is #[repr(C)] with two c_int fields; all bit patterns are valid.
            fsid(unsafe { std::mem::transmute::<libc::fsid_t, [u32; 2]>(stat.f_fsid) })
        }
        VolumeProbe::BtrfsIoctl => btrfs_volume(file),
        VolumeProbe::XfsIoctl => xfs_volume(file),
        VolumeProbe::GetFsUuidIoctl => {
            let mut fsuuid = [0_u8; 17];
            ioctl_read(file, 0x15, 0, &mut fsuuid).ok()?;
            getfsuuid(&fsuuid)
        }
    }?;
    Some((filesystem_type, volume_id))
}

#[derive(Debug, PartialEq, Eq)]
enum VolumeProbe {
    Fsid,
    BtrfsIoctl,
    XfsIoctl,
    GetFsUuidIoctl,
}

fn volume_probe(filesystem_type: u64) -> Option<VolumeProbe> {
    match filesystem_type {
        EXT4_SUPER_MAGIC | ZFS_SUPER_MAGIC | BCACHEFS_SUPER_MAGIC => Some(VolumeProbe::Fsid),
        BTRFS_SUPER_MAGIC => Some(VolumeProbe::BtrfsIoctl),
        // XFS and F2FS f_fsid encode the block device number, not the on-disk UUID.
        XFS_SUPER_MAGIC => Some(VolumeProbe::XfsIoctl),
        F2FS_SUPER_MAGIC => Some(VolumeProbe::GetFsUuidIoctl),
        _ => None,
    }
}

fn btrfs_volume(file: &fs::File) -> Option<String> {
    #[repr(C)]
    struct FilesystemInfo {
        devices: [u64; 2],
        fsid: [u8; 16],
        geometry: [u32; 4],
        flags: u64,
        generation: u64,
        metadata_uuid: [u8; 16],
        reserved: [u8; 944],
    }
    const METADATA_UUID: u64 = 1 << 2;
    let mut filesystem = FilesystemInfo {
        devices: [0; 2],
        fsid: [0; 16],
        geometry: [0; 4],
        flags: METADATA_UUID,
        generation: 0,
        metadata_uuid: [0; 16],
        reserved: [0; 944],
    };
    // A cloned Btrfs volume may have a temporary mount FSID.
    ioctl_read(file, 0x94, 31, &mut filesystem).ok()?;
    if filesystem.flags & METADATA_UUID != 0 && filesystem.metadata_uuid != [0; 16] {
        uuid(&filesystem.metadata_uuid)
    } else {
        uuid(&filesystem.fsid)
    }
}

fn xfs_volume(file: &fs::File) -> Option<String> {
    #[repr(C)]
    struct Geometry {
        layout: [u32; 8],
        counts: [u64; 4],
        uuid: [u8; 16],
        flags: [u32; 7],
    }
    let mut geometry = Geometry {
        layout: [0; 8],
        counts: [0; 4],
        uuid: [0; 16],
        flags: [0; 7],
    };
    ioctl_read(file, b'X', 100, &mut geometry).ok()?;
    uuid(&geometry.uuid)
}

fn ioctl_read<T>(file: &fs::File, kind: u8, number: u8, buffer: &mut T) -> io::Result<()> {
    // Linux x86_64/aarch64 use the asm-generic _IOR encoding.
    let request =
        (2 << 30) | ((size_of::<T>() as u32) << 16) | (u32::from(kind) << 8) | u32::from(number);
    // SAFETY: file owns the descriptor and the request writes at most size_of::<T>() bytes.
    if unsafe { libc::ioctl(file.as_raw_fd(), request as _, std::ptr::from_mut(buffer)) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn fsid([first, second]: [u32; 2]) -> Option<String> {
    ([first, second] != [0, 0]).then(|| format!("fsid:{first:08x}:{second:08x}"))
}

fn uuid(bytes: &[u8]) -> Option<String> {
    if bytes.iter().all(|&byte| byte == 0) {
        return None;
    }
    let mut id = String::with_capacity(5 + bytes.len() * 2);
    id.push_str("uuid:");
    for byte in bytes {
        write!(id, "{byte:02x}").unwrap();
    }
    Some(id)
}

fn getfsuuid([len, id @ ..]: &[u8; 17]) -> Option<String> {
    uuid(id.get(..usize::from(*len))?)
}

fn start(pid: u32) -> io::Result<u64> {
    let bytes = fs::read(format!("/proc/{pid}/stat"))?;
    parse_start(pid, &bytes)
}

fn parse_start(pid: u32, bytes: &[u8]) -> io::Result<u64> {
    let invalid = || unobservable("truncated or invalid kernel process stat");
    let left = bytes.iter().position(|&b| b == b'(').ok_or_else(invalid)?;
    let right = bytes.iter().rposition(|&b| b == b')').ok_or_else(invalid)?;
    if right <= left || bytes.last() != Some(&b'\n') {
        return Err(invalid());
    }
    let reported_pid = std::str::from_utf8(&bytes[..left])
        .map_err(|_| invalid())?
        .trim()
        .parse::<u32>()
        .map_err(|_| invalid())?;
    if reported_pid != pid {
        return Err(invalid());
    }
    // comm may contain spaces, parentheses, newlines and non-UTF8 bytes. Only
    // parse fields after its final closing parenthesis. starttime is field 22.
    let fields: Vec<_> = bytes[right + 1..]
        .split(u8::is_ascii_whitespace)
        .filter(|field| !field.is_empty())
        .collect();
    if fields.len() < 50 || fields[0].len() != 1 {
        return Err(invalid());
    }
    std::str::from_utf8(fields[19])
        .map_err(|_| invalid())?
        .parse()
        .map_err(|_| invalid())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_machine_ids_only() {
        assert_eq!(
            parse_machine_id("551873f84f0b4ba7940ceaab43bd7a0b\n").as_deref(),
            Some("551873f84f0b4ba7940ceaab43bd7a0b")
        );
        for invalid in [
            "",
            "uninitialized\n",
            "00000000000000000000000000000000\n",
            "551873F84F0B4BA7940CEAAB43BD7A0B\n",
            "551873f84f0b4ba7940ceaab43bd7a0",
            "551873f8-4f0b-4ba7-940c-eaab43bd7a0b",
            "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
        ] {
            assert_eq!(
                parse_machine_id(invalid),
                None,
                "unexpectedly accepted {invalid:?}"
            );
        }
    }

    #[test]
    fn probes_only_persistent_local_volumes_with_nonzero_ids() {
        for (magic, probe) in [
            (EXT4_SUPER_MAGIC, VolumeProbe::Fsid),
            (ZFS_SUPER_MAGIC, VolumeProbe::Fsid),
            (BCACHEFS_SUPER_MAGIC, VolumeProbe::Fsid),
            (BTRFS_SUPER_MAGIC, VolumeProbe::BtrfsIoctl),
            (XFS_SUPER_MAGIC, VolumeProbe::XfsIoctl),
            (F2FS_SUPER_MAGIC, VolumeProbe::GetFsUuidIoctl),
        ] {
            assert_eq!(volume_probe(magic), Some(probe));
        }
        for rejected in [
            0x794c_7630_u64, // overlayfs
            0x0102_1994_u64, // tmpfs
            0x8584_58f6_u64, // ramfs
            0x0102_1997_u64, // v9fs / 9p
            0x6969_u64,      // nfs
            0x6573_5546_u64, // fuse
        ] {
            assert_eq!(volume_probe(rejected), None, "{rejected:#x}");
        }
        assert_eq!(fsid([0, 0]), None);
        assert_eq!(fsid([1, 0]).as_deref(), Some("fsid:00000001:00000000"));
        assert_eq!(uuid(&[0; 16]), None);
        let mut fsuuid = [0; 17];
        assert_eq!(getfsuuid(&fsuuid), None);
        fsuuid[0] = 17;
        assert_eq!(getfsuuid(&fsuuid), None);
        fsuuid[0] = 16;
        assert_eq!(getfsuuid(&fsuuid), None);
        fsuuid[0] = 1;
        fsuuid[1] = 0xab;
        assert_eq!(getfsuuid(&fsuuid).as_deref(), Some("uuid:ab"));
    }
}
