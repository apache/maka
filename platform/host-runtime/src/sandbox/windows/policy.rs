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

use super::{WriteAccess, WriteRule};
use maka_sandbox::filesystem::{Access, Policy, Rule, Scope};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    fs::OpenOptions,
    io,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, READ_CONTROL,
};

// Native targets include deny descendants, not just caller-supplied rules.

#[derive(Clone, Debug)]
struct PathKey(PathBuf);

impl PartialEq for PathKey {
    fn eq(&self, other: &Self) -> bool {
        maka_sandbox::compare_paths(&self.0, &other.0).is_eq()
    }
}

impl Eq for PathKey {}

impl PartialOrd for PathKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PathKey {
    fn cmp(&self, other: &Self) -> Ordering {
        maka_sandbox::compare_paths(&self.0, &other.0)
    }
}

pub(super) struct Plan {
    pub reads: Vec<Rule>,
    pub writes: Vec<WriteRule>,
    pub disable_read_group: bool,
}
impl Plan {
    pub fn compile(
        policy: &Policy,
        helper: &Path,
        executable: &Path,
        cwd: &Path,
    ) -> io::Result<Self> {
        let compiled = policy.compile().map_err(io::Error::other)?;
        let policy = compiled.policy();
        if policy.default != Access::Read || !policy.deny_globs.is_empty() {
            return Err(unsupported(
                "Windows execution requires a read-default path policy without deny globs",
            ));
        }
        let normalized_helper = maka_sandbox::policy_path_from_resolved(helper);
        let helper = normalized_helper.as_deref().unwrap_or(helper);
        if !compiled.access(cwd).can_read()
            || !compiled.access(executable).can_read()
            || !compiled.access(helper).can_read()
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "sandbox denies its working directory or executable",
            ));
        }
        let mut reads = BTreeMap::new();
        // Only launch-critical reads belong to account preparation. Broad
        // default reads are prepared independently for the installation group.
        reads.insert(
            PathKey(cwd.to_owned()),
            (Scope::Subtree, compiled.access(cwd)),
        );
        let owner = maka_event_log::root::windows::account_sid()?;
        let account_home = maka_sandbox::account_home()
            .and_then(|home| maka_sandbox::canonical_policy_path(home).map_err(io::Error::other))?;
        let mut disable_read_group = false;
        let mut directories = Vec::new();
        if let Ok((_, file)) = maka_sandbox::windows::acl::Target::capture(executable)
            && maka_sandbox::windows::acl::manageable_by(&file, &owner)?
        {
            reads.insert(PathKey(executable.to_owned()), (Scope::Exact, Access::Read));
        }
        for rule in &policy.rules {
            let metadata = rule.path.symlink_metadata().map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    unsupported(format!(
                        "sandbox boundary {} does not exist; request access to an existing parent and create the path inside the sandbox",
                        rule.path.display()
                    ))
                } else {
                    error
                }
            })?;
            if rule.scope == Scope::Exact && metadata.is_dir() {
                return Err(unsupported(
                    "exact directory policy needs a distinct descendant boundary",
                ));
            }
            // Account-backed sandboxes only reach the Host user's profile via
            // ReadGroup grants prepared by `reads.rs` (plus any explicitly
            // shared public entries). When the policy denies the entire user
            // profile, disable ReadGroup in the restricted token instead of
            // walking the whole profile tree and tripping Windows Profile
            // Service compatibility junctions (My Documents, Application Data).
            let token_denied_home = rule.access == Access::Deny
                && rule.scope == Scope::Subtree
                && same_path(&rule.path, &account_home)
                && !publicly_readable(&rule.path)?;
            let effective_scope = if token_denied_home {
                disable_read_group = true;
                Scope::Exact
            } else {
                rule.scope
            };
            if reads
                .insert(PathKey(rule.path.clone()), (effective_scope, rule.access))
                .is_some_and(|(scope, _)| scope != effective_scope)
            {
                return Err(unsupported("conflicting Windows ACL scopes"));
            }
            if token_denied_home {
                let entries = match std::fs::read_dir(&rule.path) {
                    Ok(entries) => entries,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                };
                for entry in entries {
                    let entry = entry?;
                    let path = entry.path();
                    if compiled.access(&path) != Access::Deny {
                        continue;
                    }
                    let metadata = match entry.metadata() {
                        Ok(metadata) => metadata,
                        Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                        Err(error) => return Err(error),
                    };
                    match is_disallowed_reparse_entry(&path, &metadata) {
                        Ok(true) => continue,
                        Ok(false) => {}
                        Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                        Err(error) => return Err(error),
                    }
                    if !publicly_readable(&path)? {
                        continue;
                    }
                    let scope = if metadata.is_dir() {
                        Scope::Subtree
                    } else {
                        Scope::Exact
                    };
                    reads
                        .entry(PathKey(path.clone()))
                        .or_insert((scope, Access::Deny));
                    if metadata.is_dir() {
                        directories.push(path);
                    }
                }
            } else if rule.access == Access::Deny && rule.scope == Scope::Subtree {
                directories.push(rule.path.clone());
            }
        }
        // Inherited denies do not override a child's explicit allow and never
        // reach protected DACLs. Pin direct denies for the existing subtree;
        // inherited entries still protect ordinary future children. A command
        // cannot create or change a DACL inside its denied surface.
        let mut visited = BTreeSet::new();
        while let Some(directory) = directories.pop() {
            if !visited.insert(PathKey(directory.clone())) {
                continue;
            }
            if !directory.symlink_metadata()?.is_dir() {
                continue;
            }
            let entries = match std::fs::read_dir(&directory) {
                Ok(entries) => entries,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            for entry in entries {
                let entry = entry?;
                let path = entry.path();
                if compiled.access(&path) != Access::Deny {
                    continue;
                }
                let metadata = entry.metadata()?;
                if is_disallowed_reparse_entry(&path, &metadata)? {
                    return Err(unsupported(
                        "Windows denied subtree contains a reparse point",
                    ));
                }
                let scope = if metadata.is_dir() {
                    Scope::Subtree
                } else {
                    Scope::Exact
                };
                reads
                    .entry(PathKey(path.clone()))
                    .or_insert((scope, Access::Deny));
                if metadata.is_dir() {
                    directories.push(path);
                }
            }
        }
        // Provider-based shells inspect ancestor metadata when entering cwd.
        // Do not reopen an explicitly denied ancestor merely for convenience.
        for path in [cwd, executable, helper] {
            for ancestor in path.ancestors() {
                let ancestor_key = PathKey(ancestor.to_owned());
                if compiled.access(ancestor).can_read() && !reads.contains_key(&ancestor_key) {
                    // Never acquire optional system-directory ACLs merely
                    // because this invocation happens to be elevated.
                    match maka_sandbox::windows::acl::Target::capture(ancestor) {
                        Ok((_, file)) => {
                            if !maka_sandbox::windows::acl::manageable_by(&file, &owner)? {
                                continue;
                            }
                        }
                        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => continue,
                        Err(error) => return Err(error),
                    }
                    reads
                        .entry(ancestor_key)
                        .or_insert((Scope::Exact, Access::Read));
                }
            }
        }
        let mut writes = BTreeMap::new();
        for rule in &policy.rules {
            let access = if rule.access == Access::Write {
                if policy.rules.iter().any(|child| {
                    !same_path(&child.path, &rule.path)
                        && maka_sandbox::path_within(&child.path, &rule.path)
                        && child.access != Access::Write
                }) {
                    WriteAccess::Preserve
                } else {
                    WriteAccess::Allowed
                }
            } else {
                WriteAccess::Denied
            };
            let scope = if disable_read_group
                && rule.access == Access::Deny
                && rule.scope == Scope::Subtree
                && same_path(&rule.path, &account_home)
            {
                Scope::Exact
            } else {
                rule.scope
            };
            writes.insert(PathKey(rule.path.clone()), (scope, access));
        }
        // A guard is useless if a writable intermediate directory can move
        // away with it. Protect every writable ancestor, not just rule roots.
        for rule in policy
            .rules
            .iter()
            .filter(|rule| rule.access != Access::Write)
        {
            for ancestor in rule.path.ancestors().skip(1) {
                if compiled.access(ancestor) == Access::Write {
                    // Only this directory must resist rename/delete. Its children
                    // already inherit the writable root's grant; propagating it
                    // again at every intermediate ancestor repeatedly walks the
                    // same tree during both preparation and settlement.
                    writes
                        .entry(PathKey(ancestor.to_owned()))
                        .and_modify(|(_, access)| *access = WriteAccess::Preserve)
                        .or_insert((Scope::Exact, WriteAccess::Preserve));
                    reads
                        .entry(PathKey(ancestor.to_owned()))
                        .or_insert((Scope::Exact, Access::Write));
                }
            }
        }
        reads.insert(PathKey(helper.to_owned()), (Scope::Exact, Access::Read));
        Ok(Self {
            reads: reads
                .into_iter()
                .map(|(PathKey(path), (scope, access))| Rule {
                    path,
                    scope,
                    access,
                })
                .collect(),
            writes: writes
                .into_iter()
                .map(|(PathKey(path), (scope, access))| WriteRule {
                    path,
                    scope,
                    access,
                })
                .collect(),
            disable_read_group,
        })
    }
}
fn is_disallowed_reparse_entry(path: &Path, metadata: &std::fs::Metadata) -> io::Result<bool> {
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
        return Ok(false);
    }
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    maka_sandbox::windows::is_disallowed_reparse_point(&file)
}
fn publicly_readable(path: &Path) -> io::Result<bool> {
    let file = match OpenOptions::new()
        .access_mode(READ_CONTROL)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    for identity in ["S-1-5-32-545", "S-1-5-11", "S-1-1-0"] {
        if maka_sandbox::windows::acl::allows_any_read(&file, identity)? {
            return Ok(true);
        }
    }
    Ok(false)
}
fn same_path(left: &Path, right: &Path) -> bool {
    maka_sandbox::compare_paths(left, right).is_eq()
}
fn unsupported(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intermediate_guards_do_not_repropagate_the_writable_tree() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().to_owned();
        let parent = root.join("nested");
        let protected = parent.join("protected");
        std::fs::create_dir_all(&protected).unwrap();
        let executable = std::env::current_exe().unwrap();
        let plan = Plan::compile(
            &Policy {
                default: Access::Read,
                rules: vec![
                    Rule::subtree(&root, Access::Write),
                    Rule::subtree(&protected, Access::Read),
                ],
                deny_globs: Vec::new(),
            },
            &executable,
            &executable,
            &root,
        )
        .unwrap();
        let root_write = plan.writes.iter().find(|rule| rule.path == root).unwrap();
        assert_eq!(root_write.scope, Scope::Subtree);
        assert!(matches!(root_write.access, WriteAccess::Preserve));
        let parent_write = plan.writes.iter().find(|rule| rule.path == parent).unwrap();
        assert_eq!(parent_write.scope, Scope::Exact);
        assert!(matches!(parent_write.access, WriteAccess::Preserve));
        let parent_read = plan.reads.iter().find(|rule| rule.path == parent).unwrap();
        assert_eq!(parent_read.scope, Scope::Exact);
    }

    #[test]
    fn denying_account_home_disables_read_group_without_walking_profile_junctions() {
        let home =
            maka_sandbox::canonical_policy_path(maka_sandbox::account_home().unwrap()).unwrap();
        let source = tempfile::tempdir().unwrap();
        let source_path = maka_sandbox::canonical_policy_path(source.path()).unwrap();
        let executable =
            maka_sandbox::canonical_policy_path(std::env::current_exe().unwrap()).unwrap();
        let plan = Plan::compile(
            &Policy {
                default: Access::Read,
                rules: vec![
                    Rule::subtree(&home, Access::Deny),
                    Rule::subtree(&source_path, Access::Read),
                    Rule::exact(&executable, Access::Read),
                ],
                deny_globs: Vec::new(),
            },
            &executable,
            &executable,
            &source_path,
        )
        .unwrap();
        assert!(plan.disable_read_group);
        assert!(
            plan.reads
                .iter()
                .any(|rule| same_path(&rule.path, &home) && rule.access == Access::Deny)
        );
    }

    #[test]
    fn mixed_case_boundaries_preserve_guards_without_duplicates() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().to_owned();
        let parent = root.join("Nested");
        let protected = parent.join("Protected");
        std::fs::create_dir_all(&protected).unwrap();
        let root_upper = PathBuf::from(root.to_string_lossy().to_ascii_uppercase());
        let root_lower = PathBuf::from(root.to_string_lossy().to_ascii_lowercase());
        let protected_lower = PathBuf::from(protected.to_string_lossy().to_ascii_lowercase());
        let executable = std::env::current_exe().unwrap();
        let executable_lower = PathBuf::from(executable.to_string_lossy().to_ascii_lowercase());
        let plan = Plan::compile(
            &Policy {
                default: Access::Read,
                rules: vec![
                    Rule::subtree(&root_upper, Access::Write),
                    Rule::subtree(&protected_lower, Access::Read),
                ],
                deny_globs: Vec::new(),
            },
            &executable_lower,
            &executable,
            &root_lower,
        )
        .unwrap();
        let root_writes: Vec<_> = plan
            .writes
            .iter()
            .filter(|rule| same_path(&rule.path, &root))
            .collect();
        assert_eq!(root_writes.len(), 1);
        assert_eq!(root_writes[0].scope, Scope::Subtree);
        assert!(matches!(root_writes[0].access, WriteAccess::Preserve));
        let root_reads: Vec<_> = plan
            .reads
            .iter()
            .filter(|rule| same_path(&rule.path, &root))
            .collect();
        assert_eq!(root_reads.len(), 1);
        assert_eq!(root_reads[0].scope, Scope::Subtree);
        let parent_writes: Vec<_> = plan
            .writes
            .iter()
            .filter(|rule| same_path(&rule.path, &parent))
            .collect();
        assert_eq!(parent_writes.len(), 1);
        assert_eq!(parent_writes[0].scope, Scope::Exact);
        assert!(matches!(parent_writes[0].access, WriteAccess::Preserve));
        let exe_reads: Vec<_> = plan
            .reads
            .iter()
            .filter(|rule| same_path(&rule.path, &executable))
            .collect();
        assert_eq!(exe_reads.len(), 1);
    }

    #[test]
    fn verbatim_helper_path_is_normalized_for_policy_matching() {
        let directory = tempfile::tempdir().unwrap();
        let root = maka_sandbox::canonical_policy_path(directory.path()).unwrap();
        let raw_exe = std::fs::canonicalize(std::env::current_exe().unwrap()).unwrap();
        assert!(
            raw_exe.to_string_lossy().starts_with(r"\\?\"),
            "expected std::fs::canonicalize to return a verbatim path on Windows: {}",
            raw_exe.display()
        );
        let executable = maka_sandbox::policy_path_from_resolved(&raw_exe)
            .unwrap()
            .into_owned();
        let plan = Plan::compile(
            &Policy {
                default: Access::Read,
                rules: vec![Rule::subtree(&root, Access::Write)],
                deny_globs: Vec::new(),
            },
            &raw_exe,
            &executable,
            &root,
        )
        .unwrap();
        let helper_read = plan
            .reads
            .iter()
            .find(|rule| same_path(&rule.path, &executable))
            .expect("normalized helper read rule");
        assert_eq!(helper_read.path, executable);
        assert_eq!(helper_read.scope, Scope::Exact);
        assert_eq!(helper_read.access, Access::Read);
    }

    #[test]
    fn denied_and_unsafe_verbatim_helper_paths_fail_closed() {
        let directory = tempfile::tempdir().unwrap();
        let root = maka_sandbox::canonical_policy_path(directory.path()).unwrap();
        let raw_exe = std::fs::canonicalize(std::env::current_exe().unwrap()).unwrap();
        let executable = maka_sandbox::policy_path_from_resolved(&raw_exe)
            .unwrap()
            .into_owned();
        let exe_dir = executable.parent().unwrap();
        let denied = Plan::compile(
            &Policy {
                default: Access::Read,
                rules: vec![
                    Rule::subtree(exe_dir, Access::Deny),
                    Rule::subtree(&root, Access::Write),
                ],
                deny_globs: Vec::new(),
            },
            &raw_exe,
            &root,
            &root,
        );
        assert_eq!(
            denied.err().map(|error| error.kind()),
            Some(io::ErrorKind::PermissionDenied)
        );
        let unsafe_helper = Plan::compile(
            &Policy {
                default: Access::Read,
                rules: vec![Rule::subtree(&root, Access::Write)],
                deny_globs: Vec::new(),
            },
            Path::new(r"\\?\C:\project.\maka.exe"),
            &executable,
            &root,
        );
        assert_eq!(
            unsafe_helper.err().map(|error| error.kind()),
            Some(io::ErrorKind::PermissionDenied)
        );
    }
}
