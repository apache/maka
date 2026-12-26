// Portions adapted from OpenAI Codex (codex-rs/mxc-sandbox, revision
// 4610b573e59b211bf9430cf6ffb97cfb84623090) under the Apache License 2.0.
// Copyright 2025 OpenAI. See platform/sandbox/README.md and the repository LICENSE.

use crate::{
    Error, Network,
    filesystem::{Access, Compiled, Policy, Scope},
    path,
};
use mxc_sdk::v1::{
    ContainerRequest, Containment, FilesystemPolicy, NetworkAction, NetworkEgressPolicy,
    NetworkIngressPolicy, NetworkPeerPolicy, NetworkPolicy, NetworkRulePolicy, UiPolicy,
    configs::{ProcessContainerConfig, ProcessContainerUi, ProcessContainerUiIsolation},
};
use std::{
    collections::HashMap,
    fs, io,
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
};
use windows_sys::Win32::Foundation::{
    ERROR_BAD_NETPATH, ERROR_CONNECTION_UNAVAIL, ERROR_DEVICE_NOT_CONNECTED, ERROR_NOT_READY,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, GetDriveTypeW, GetLogicalDrives,
};

type ObjectId = (u64, [u8; 16]);

#[derive(Clone, Copy)]
enum ObjectState {
    Unknown,
    Present(ObjectId),
    Missing,
}

struct Entry {
    path: PathBuf,
    state: ObjectState,
}

#[derive(Default)]
struct Buckets {
    read: Vec<Entry>,
    write: Vec<Entry>,
    deny: Vec<Entry>,
}

fn launch_snapshot(policy: &Compiled) -> Result<Option<Compiled>, Error> {
    if policy.policy().deny_globs.is_empty() {
        return Ok(None);
    }
    policy.process_snapshot()?.compile().map(Some)
}

pub(super) fn prepare(
    filesystem: &Policy,
    network: &Network,
    cwd: &Path,
) -> Result<ContainerRequest, Error> {
    path::validate(cwd)?;
    let compiled = filesystem.compile()?;
    let snapshot = launch_snapshot(&compiled)?;
    let filesystem = snapshot.as_ref().unwrap_or(&compiled);
    if !filesystem.access(cwd).can_read() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "sandbox denies its working directory",
        )
        .into());
    }
    let volumes = volume_roots(cwd)?;
    let policy = filesystem_policy(filesystem, &volumes, cwd)?;
    let mut native = ProcessContainerConfig::default();
    let mut desktop = ProcessContainerUi::default();
    desktop.isolation = ProcessContainerUiIsolation::Desktop;
    native.ui = Some(desktop);
    native.capabilities.push("registryRead".into());
    let mut request = ContainerRequest::new("");
    request.containment = Containment::ProcessContainer(native);
    request.filesystem = Some(policy);
    request.network = Some(network_policy(network));
    request.ui = Some(UiPolicy {
        disable: false,
        ..Default::default()
    });
    Ok(request)
}

fn filesystem_policy(
    compiled: &Compiled,
    volumes: &[PathBuf],
    cwd: &Path,
) -> Result<FilesystemPolicy, Error> {
    let filesystem = compiled.policy();
    let mut read = Vec::new();
    let mut write = Vec::new();
    let mut deny = Vec::new();
    let mut volume_dirs: Vec<Option<fs::ReadDir>> = (0..volumes.len()).map(|_| None).collect();
    if filesystem.default != Access::Deny {
        for (index, volume) in volumes.iter().enumerate() {
            let state = if filesystem.default == Access::Read {
                let Some(state) = implicit_read_root(volume, cwd) else {
                    continue;
                };
                state
            } else {
                ObjectState::Unknown
            };
            match fs::read_dir(volume) {
                Ok(entries) => volume_dirs[index] = Some(entries),
                Err(error) if inaccessible_volume(&error) => continue,
                Err(error) => return Err(error.into()),
            }
            let entry = Entry {
                path: volume.clone(),
                state,
            };
            match filesystem.default {
                Access::Read => read.push(entry),
                Access::Write => write.push(entry),
                Access::Deny => unreachable!(),
            }
        }
    }
    let mut last_rule: Option<(&Path, Access)> = None;
    for rule in &filesystem.rules {
        let mut state = ObjectState::Unknown;
        if rule.scope == Scope::Exact || rule.access != Access::Deny {
            match inspect_rule_object(&rule.path, rule.scope == Scope::Exact) {
                Ok(id) => state = ObjectState::Present(id),
                Err(Error::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                    if fs::symlink_metadata(&rule.path).is_ok() {
                        return Err(Error::Invalid(
                            "MXC policy contains a dangling filesystem link".into(),
                        ));
                    }
                    if rule.access != Access::Deny {
                        return Err(Error::Unsupported(
                            "native MXC ignores missing filesystem grants; prepare existing boundaries before launch".into(),
                        ));
                    }
                    state = ObjectState::Missing;
                }
                Err(error) => return Err(error),
            }
        }
        if let Some((previous_path, previous_access)) = last_rule
            && path::compare(previous_path, &rule.path).is_eq()
        {
            match previous_access {
                Access::Read => read.pop(),
                Access::Write => write.pop(),
                Access::Deny => deny.pop(),
            };
        } else if volume_index(volumes, &rule.path).is_some() {
            for entries in [&mut read, &mut write, &mut deny] {
                entries.retain(|entry| !path::compare(&entry.path, &rule.path).is_eq());
            }
        }
        last_rule = Some((&rule.path, rule.access));
        let entry = Entry {
            path: rule.path.clone(),
            state,
        };
        match rule.access {
            Access::Read => read.push(entry),
            Access::Write => write.push(entry),
            Access::Deny => deny.push(entry),
        }
    }
    // Resolve junction/hardlink identities before expanding volume grants so
    // generated children inherit any restriction on the volume itself.
    let mut normalized = normalize(Buckets { read, write, deny })?;
    sort_and_dedup(&mut normalized.read);
    sort_and_dedup(&mut normalized.write);
    let denied_index = sorted_paths(&normalized.deny);
    let write = expand_volume_roots(
        normalized.write,
        volumes,
        &mut volume_dirs,
        &normalized.read,
        &denied_index,
    )?;
    let read = expand_volume_roots(
        normalized.read,
        volumes,
        &mut volume_dirs,
        &write,
        &denied_index,
    )?;
    let normalized = normalize(Buckets {
        read,
        write,
        deny: normalized.deny,
    })?;
    Ok(FilesystemPolicy {
        readonly_paths: strings(normalized.read)?,
        readwrite_paths: strings(normalized.write)?,
        denied_paths: strings(normalized.deny)?,
        ..Default::default()
    })
}

fn network_policy(network: &Network) -> NetworkPolicy {
    let default = if matches!(network, Network::Allowed) {
        NetworkAction::Allow
    } else {
        NetworkAction::Deny
    };
    let restricted = matches!(network, Network::Restricted { .. });
    let loopback = NetworkRulePolicy {
        to: Some(vec![
            NetworkPeerPolicy::new("127.0.0.0/8"),
            NetworkPeerPolicy::new("::1/128"),
        ]),
        ports: None,
    };
    NetworkPolicy {
        egress: Some(NetworkEgressPolicy {
            default: Some(default),
            allow: restricted.then(|| vec![loopback]),
            deny: None,
        }),
        ingress: Some(NetworkIngressPolicy {
            default: Some(default),
            host_loopback: Some(if restricted {
                NetworkAction::Allow
            } else {
                default
            }),
        }),
        runtime_config: None,
    }
}

fn open_object(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
}

fn object(path: &Path) -> io::Result<ObjectId> {
    let file = open_object(path)?;
    let id = crate::windows::file_identity(&file)?;
    Ok((id.VolumeSerialNumber, id.FileId.Identifier))
}

fn inspect_rule_object(path: &Path, reject_dir: bool) -> Result<ObjectId, Error> {
    let file = open_object(path)?;
    if reject_dir && file.metadata()?.is_dir() {
        return Err(Error::Unsupported(
            "native MXC cannot express an exact directory permission".into(),
        ));
    }
    let id = crate::windows::file_identity(&file)?;
    Ok((id.VolumeSerialNumber, id.FileId.Identifier))
}

// PSEC grants apply to objects. All spellings of a junction or hardlink
// must carry the intersection of their permissions, including generated grants.
fn normalize(buckets: Buckets) -> Result<Buckets, Error> {
    let total = buckets.read.len() + buckets.write.len() + buckets.deny.len();
    let mut entries = Vec::with_capacity(total);
    let mut access_by_id = HashMap::with_capacity(total);
    for (bucket, access) in [
        (buckets.read, Access::Read),
        (buckets.write, Access::Write),
        (buckets.deny, Access::Deny),
    ] {
        for mut entry in bucket {
            let id = match entry.state {
                ObjectState::Present(id) => Some(id),
                ObjectState::Missing => None,
                ObjectState::Unknown => match object(&entry.path) {
                    Ok(id) => {
                        entry.state = ObjectState::Present(id);
                        Some(id)
                    }
                    Err(error)
                        if access == Access::Deny && error.kind() == io::ErrorKind::NotFound =>
                    {
                        entry.state = ObjectState::Missing;
                        None
                    }
                    Err(error) => return Err(error.into()),
                },
            };
            if let Some(id) = id {
                access_by_id
                    .entry(id)
                    .and_modify(|existing: &mut Access| *existing = existing.intersect(access))
                    .or_insert(access);
            }
            entries.push((entry, access));
        }
    }
    let mut result = Buckets::default();
    for (entry, access) in entries {
        let effective = match entry.state {
            ObjectState::Present(id) => access_by_id[&id],
            ObjectState::Missing | ObjectState::Unknown => access,
        };
        match effective {
            Access::Read => result.read.push(entry),
            Access::Write => result.write.push(entry),
            Access::Deny => result.deny.push(entry),
        }
    }
    Ok(result)
}

fn volume_roots(cwd: &Path) -> io::Result<Vec<PathBuf>> {
    // SAFETY: GetLogicalDrives takes no arguments and returns a drive bitmask.
    let mask = unsafe { GetLogicalDrives() };
    if mask == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut roots: Vec<_> = (0..26)
        .filter(|index| mask & (1 << index) != 0)
        .map(|index| PathBuf::from(format!("{}:\\", char::from(b'A' + index as u8))))
        .collect();
    // UNC working directories do not appear in GetLogicalDrives.
    if let Some(root) = cwd.ancestors().last()
        && volume_index(&roots, root).is_none()
    {
        roots.push(root.into());
    }
    Ok(roots)
}

fn implicit_read_root(root: &Path, cwd: &Path) -> Option<ObjectState> {
    const DRIVE_REMOTE: u32 = 4;
    let wide: Vec<_> = root.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: the root is NUL terminated for this call.
    if (unsafe { GetDriveTypeW(wide.as_ptr()) }) != DRIVE_REMOTE || path::within(cwd, root) {
        return Some(ObjectState::Unknown);
    }
    object(root).ok().map(ObjectState::Present)
}

// PSEC volume-root grants do not recurse. Like Codex, grant their current
// immediate children as a launch snapshot; a later root-level child is ungranted.
fn expand_volume_roots(
    mut roots: Vec<Entry>,
    volumes: &[PathBuf],
    volume_dirs: &mut [Option<fs::ReadDir>],
    excluded_entries: &[Entry],
    excluded_paths: &[&Path],
) -> Result<Vec<Entry>, Error> {
    let mut added = Vec::new();
    let mut inaccessible = Vec::new();
    for (root_idx, root) in roots.iter().enumerate() {
        let Some(index) = volume_index(volumes, &root.path) else {
            continue;
        };
        let entries = match volume_dirs[index].take() {
            Some(entries) => entries,
            None => match fs::read_dir(&root.path) {
                Ok(entries) => entries,
                Err(error) if inaccessible_volume(&error) => {
                    inaccessible.push(root_idx);
                    continue;
                }
                Err(error) => return Err(error.into()),
            },
        };
        for entry in entries {
            let child = entry?.path();
            if child.to_str().is_none()
                || contains_entry(excluded_entries, &child)
                || contains_sorted(excluded_paths, &child)
                || contains_entry(&roots, &child)
            {
                continue;
            }
            if let Ok(id) = object(&child) {
                added.push(Entry {
                    path: child,
                    state: ObjectState::Present(id),
                });
            }
        }
    }
    if !inaccessible.is_empty() {
        let mut drop_iter = inaccessible.into_iter().peekable();
        let mut index = 0;
        roots.retain(|_| {
            let keep = drop_iter.peek() != Some(&index);
            if !keep {
                drop_iter.next();
            }
            index += 1;
            keep
        });
    }
    if !added.is_empty() {
        roots.extend(added);
        sort_and_dedup(&mut roots);
    }
    Ok(roots)
}

fn sort_and_dedup(entries: &mut Vec<Entry>) {
    entries.sort_by(|a, b| path::compare(&a.path, &b.path));
    entries.dedup_by(|a, b| path::compare(&a.path, &b.path).is_eq());
}

fn inaccessible_volume(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::PermissionDenied
            | io::ErrorKind::NotFound
            | io::ErrorKind::NetworkUnreachable
            | io::ErrorKind::HostUnreachable
    ) || matches!(
        error.raw_os_error().map(|code| code as u32),
        Some(
            ERROR_NOT_READY
                | ERROR_DEVICE_NOT_CONNECTED
                | ERROR_BAD_NETPATH
                | ERROR_CONNECTION_UNAVAIL
        )
    )
}

fn volume_index(volumes: &[PathBuf], path: &Path) -> Option<usize> {
    volumes
        .iter()
        .position(|volume| path::compare(volume, path).is_eq())
}

fn contains_entry(sorted: &[Entry], path: &Path) -> bool {
    sorted
        .binary_search_by(|entry| path::compare(&entry.path, path))
        .is_ok()
}

fn contains_sorted(sorted: &[&Path], path: &Path) -> bool {
    sorted
        .binary_search_by(|candidate| path::compare(candidate, path))
        .is_ok()
}

fn sorted_paths(entries: &[Entry]) -> Vec<&Path> {
    let mut paths: Vec<_> = entries.iter().map(|entry| entry.path.as_path()).collect();
    paths.sort_by(|a, b| path::compare(a, b));
    paths
}

fn strings(entries: Vec<Entry>) -> Result<Vec<String>, Error> {
    entries
        .into_iter()
        .map(|entry| {
            entry
                .path
                .into_os_string()
                .into_string()
                .map_err(|_| Error::Invalid("MXC requires Unicode filesystem paths".into()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filesystem::Rule;

    fn canonical(path: &Path) -> PathBuf {
        crate::canonical_policy_path(path).unwrap()
    }

    fn create_junction(link: &Path, target: &Path) {
        let status = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "mklink /J failed: {}",
            String::from_utf8_lossy(&status.stderr)
        );
    }

    #[test]
    fn restricted_network_only_grants_loopback_peers() {
        let restricted =
            Network::destination(crate::Destination::new("example.test", 443).unwrap());
        for (network, default, loopback) in [
            (Network::Allowed, NetworkAction::Allow, NetworkAction::Allow),
            (Network::Denied, NetworkAction::Deny, NetworkAction::Deny),
            (restricted, NetworkAction::Deny, NetworkAction::Allow),
        ] {
            let policy = network_policy(&network);
            let egress = policy.egress.unwrap();
            assert_eq!(egress.default, Some(default));
            let ingress = policy.ingress.unwrap();
            assert_eq!(ingress.default, Some(default));
            assert_eq!(ingress.host_loopback, Some(loopback));
            if matches!(network, Network::Restricted { .. }) {
                assert_eq!(
                    egress.allow.unwrap(),
                    [NetworkRulePolicy {
                        to: Some(vec![
                            NetworkPeerPolicy::new("127.0.0.0/8"),
                            NetworkPeerPolicy::new("::1/128")
                        ]),
                        ports: None,
                    }]
                );
            } else {
                assert!(egress.allow.is_none());
            }
        }
    }

    #[test]
    fn prepare_handles_empty_deny_globs_and_refreshes_glob_snapshots() {
        let dir = tempfile::tempdir().unwrap();
        let root = canonical(dir.path());
        let workspace = root.join("work");
        fs::create_dir(&workspace).unwrap();
        let plain = Policy {
            default: Access::Deny,
            rules: vec![Rule::subtree(&workspace, Access::Write)],
            deny_globs: Vec::new(),
        };
        let plain_prepared = prepare(&plain, &Network::Denied, &workspace)
            .unwrap()
            .filesystem
            .unwrap();
        assert!(plain_prepared.readonly_paths.is_empty());
        assert!(plain_prepared.denied_paths.is_empty());
        assert_eq!(plain_prepared.readwrite_paths.len(), 1);
        assert!(path::compare(Path::new(&plain_prepared.readwrite_paths[0]), &workspace).is_eq());

        let secret = workspace.join("fresh.secret");
        let with_globs = Policy {
            default: Access::Deny,
            rules: vec![Rule::subtree(&workspace, Access::Write)],
            deny_globs: vec![format!("{}\\*.secret", workspace.display())],
        };
        let first = prepare(&with_globs, &Network::Denied, &workspace)
            .unwrap()
            .filesystem
            .unwrap();
        assert_eq!(first.readonly_paths, plain_prepared.readonly_paths);
        assert_eq!(first.readwrite_paths, plain_prepared.readwrite_paths);
        assert!(first.denied_paths.is_empty());

        fs::write(&secret, b"top-secret").unwrap();
        let second = prepare(&with_globs, &Network::Denied, &workspace)
            .unwrap()
            .filesystem
            .unwrap();
        assert!(
            second
                .denied_paths
                .iter()
                .any(|p| path::compare(Path::new(p), &secret).is_eq()),
            "expected newly created glob match in denied_paths: {:?}",
            second.denied_paths
        );
    }

    #[test]
    fn volume_expansion_junctions_hardlinks_and_rule_precedence_preserve_isolation() {
        let dir = tempfile::tempdir().unwrap();
        let root = canonical(dir.path());
        let volume = root.join("volume");
        let work = volume.join("work");
        let public = volume.join("public");
        let secret_dir = root.join("secret");
        let vol_junction_to_secret = volume.join("link_to_secret");
        let shared_file = public.join("shared_rw.txt");
        let hardlink_ro = work.join("shared_ro.txt");
        let exact_override = work.join("exact_denied.txt");
        let missing_deny = work.join("does_not_exist.txt");

        fs::create_dir_all(&work).unwrap();
        fs::create_dir_all(&public).unwrap();
        fs::create_dir_all(&secret_dir).unwrap();
        fs::write(&shared_file, b"data").unwrap();
        fs::hard_link(&shared_file, &hardlink_ro).unwrap();
        fs::write(&exact_override, b"secret").unwrap();
        create_junction(&vol_junction_to_secret, &secret_dir);

        let policy = Policy {
            default: Access::Read,
            rules: vec![
                Rule::subtree(&work, Access::Write),
                Rule::subtree(&secret_dir, Access::Deny),
                Rule::exact(&shared_file, Access::Write),
                Rule::exact(&hardlink_ro, Access::Read),
                Rule::subtree(&exact_override, Access::Read),
                Rule::exact(&exact_override, Access::Deny),
                Rule::exact(&missing_deny, Access::Deny),
            ],
            deny_globs: Vec::new(),
        }
        .compile()
        .unwrap();

        let result = filesystem_policy(&policy, std::slice::from_ref(&volume), &work).unwrap();
        let has = |bucket: &[String], target: &Path| {
            bucket
                .iter()
                .any(|entry| path::compare(Path::new(entry), target).is_eq())
        };

        assert!(has(&result.readonly_paths, &volume));
        assert!(has(&result.readonly_paths, &public));
        assert!(has(&result.readwrite_paths, &work));
        assert!(!has(&result.readonly_paths, &work));
        assert!(has(&result.denied_paths, &vol_junction_to_secret));
        assert!(!has(&result.readonly_paths, &vol_junction_to_secret));
        assert!(has(&result.readonly_paths, &shared_file));
        assert!(has(&result.readonly_paths, &hardlink_ro));
        assert!(!has(&result.readwrite_paths, &shared_file));
        assert!(has(&result.denied_paths, &exact_override));
        assert!(!has(&result.readonly_paths, &exact_override));
        assert!(has(&result.denied_paths, &missing_deny));

        let alias_to_volume = root.join("alias_to_volume");
        create_junction(&alias_to_volume, &volume);
        let downgraded_to_read = Policy {
            default: Access::Write,
            rules: vec![Rule::subtree(&alias_to_volume, Access::Read)],
            deny_globs: Vec::new(),
        }
        .compile()
        .unwrap();
        let downgraded =
            filesystem_policy(&downgraded_to_read, std::slice::from_ref(&volume), &work).unwrap();
        assert!(downgraded.readwrite_paths.is_empty());
        assert!(has(&downgraded.readonly_paths, &volume));
        assert!(has(&downgraded.readonly_paths, &public));

        let downgraded_to_deny = Policy {
            default: Access::Write,
            rules: vec![Rule::subtree(&alias_to_volume, Access::Deny)],
            deny_globs: Vec::new(),
        }
        .compile()
        .unwrap();
        let denied =
            filesystem_policy(&downgraded_to_deny, std::slice::from_ref(&volume), &work).unwrap();
        assert!(denied.readwrite_paths.is_empty());
        assert!(denied.readonly_paths.is_empty());
        assert!(has(&denied.denied_paths, &volume));
        assert!(!has(&denied.denied_paths, &public));
    }

    #[test]
    fn fail_closed_on_missing_grants_exact_directories_dangling_links_and_denied_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let root = canonical(dir.path());
        let existing_dir = root.join("dir");
        fs::create_dir(&existing_dir).unwrap();

        let missing_write = Policy {
            default: Access::Deny,
            rules: vec![
                Rule::subtree(&root, Access::Read),
                Rule::subtree(root.join("missing"), Access::Write),
            ],
            deny_globs: Vec::new(),
        };
        assert!(matches!(
            prepare(&missing_write, &Network::Denied, &root),
            Err(Error::Unsupported(_))
        ));

        for (parent_access, exact_access) in [
            (Access::Write, Access::Read),
            (Access::Read, Access::Write),
            (Access::Read, Access::Deny),
        ] {
            let exact_dir = Policy {
                default: Access::Deny,
                rules: vec![
                    Rule::subtree(&root, parent_access),
                    Rule::exact(&existing_dir, exact_access),
                ],
                deny_globs: Vec::new(),
            };
            assert!(matches!(
                prepare(&exact_dir, &Network::Denied, &root),
                Err(Error::Unsupported(_))
            ));
        }

        let target = root.join("gone");
        let dangling = root.join("dangling");
        fs::create_dir(&target).unwrap();
        create_junction(&dangling, &target);
        fs::remove_dir(&target).unwrap();
        for rule in [
            Rule::subtree(&dangling, Access::Write),
            Rule::exact(&dangling, Access::Deny),
        ] {
            let policy = Policy {
                default: Access::Deny,
                rules: vec![Rule::subtree(&root, Access::Read), rule],
                deny_globs: Vec::new(),
            };
            assert!(matches!(
                prepare(&policy, &Network::Denied, &root),
                Err(Error::Invalid(_))
            ));
        }

        let denied_cwd = Policy {
            default: Access::Deny,
            rules: Vec::new(),
            deny_globs: Vec::new(),
        };
        assert!(matches!(
            prepare(&denied_cwd, &Network::Denied, &root),
            Err(Error::Io(error)) if error.kind() == io::ErrorKind::PermissionDenied
        ));
    }
}
