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

use super::{Access, Compiled, Policy, Rule};
use crate::{Error, path};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

impl Compiled {
    /// Materialize existing deny-glob matches for native mechanisms that cannot
    /// match names dynamically. This is a launch snapshot, never a replacement
    /// for the policy used by Host file operations or future launches.
    ///
    /// Scans include hidden/ignored entries but do not follow directory links.
    /// A matching link denies its canonical target too. Incomplete scans fail;
    /// no partial result is returned and no filesystem changes occur here.
    pub fn process_snapshot(&self) -> Result<Policy, Error> {
        if self.policy.deny_globs.is_empty() {
            return Ok(self.policy.clone());
        }
        let mut roots = BTreeSet::new();
        let mut denied = BTreeSet::new();
        for pattern in &self.policy.deny_globs {
            let mut root = PathBuf::new();
            let mut wildcard = false;
            for part in Path::new(pattern).components() {
                if part
                    .as_os_str()
                    .to_string_lossy()
                    .contains(['*', '?', '[', '{'])
                {
                    wildcard = true;
                    break;
                }
                root.push(part);
            }
            if !wildcard {
                // A literal denial can protect a missing path with the native
                // guard machinery; it does not require a directory scan.
                match fs::symlink_metadata(&root) {
                    Ok(_) => {
                        denied.insert(materialized(&root)?);
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        denied.insert(root);
                    }
                    Err(error) => return Err(error.into()),
                }
            } else if root.parent().is_none() {
                return Err(Error::Unsupported(
                    "deny glob needs a literal directory prefix below the filesystem root".into(),
                ));
            } else {
                roots.insert(root);
            }
        }
        let mut scanned = BTreeSet::new();
        let mut pending: Vec<_> = roots.into_iter().map(|root| (root, false)).collect();
        while let Some((directory, verified)) = pending.pop() {
            if !scanned.insert(directory.clone()) {
                continue;
            }
            let entries = match fs::read_dir(&directory) {
                Ok(entries) => entries,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            // Do not scan through an unrecorded ancestor alias. Resolving only
            // the eventual match would silently miss the policy's logical root.
            if !verified && !path::compare(&materialized(&directory)?, &directory).is_eq() {
                return Err(Error::Unsupported(
                    "deny glob directory prefix must be materialized on the execution Host".into(),
                ));
            }
            for entry in entries {
                let entry = entry?;
                let candidate = entry.path();
                path::validate(&candidate)?;
                let kind = entry.file_type()?;
                let text = path::glob_text(candidate.to_str().ok_or_else(|| {
                    Error::Invalid("deny glob scan encountered a non-Unicode path".into())
                })?)?;
                if self.denied.is_match(text) {
                    // Binding a symlink itself is not safe on either native
                    // backend. Mask its resolved target, including aliases.
                    denied.insert(materialized(&candidate)?);
                } else if kind.is_dir() {
                    pending.push((candidate, is_verified_non_reparse_child(&entry)));
                }
            }
        }
        let mut policy = self.policy.clone();
        policy.deny_globs.clear();
        // Glob denials cannot be reopened by a more specific ordinary rule.
        policy
            .rules
            .retain(|rule| !denied.iter().any(|root| path::within(&rule.path, root)));
        policy.rules.extend(
            denied
                .into_iter()
                .map(|root| Rule::subtree(root, Access::Deny)),
        );
        Ok(policy.compile()?.policy)
    }
}

fn materialized(path: &Path) -> Result<PathBuf, Error> {
    Ok(path::policy_path_from_resolved(&fs::canonicalize(path)?)?.into_owned())
}

#[cfg(windows)]
fn is_verified_non_reparse_child(entry: &fs::DirEntry) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    // DirEntry::metadata reads cached WIN32_FIND_DATAW attributes without
    // opening a handle. A non-reparse child of a verified canonical parent
    // cannot alias another directory; fall back to materialized() on error.
    entry
        .metadata()
        .is_ok_and(|meta| meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
}

#[cfg(not(windows))]
fn is_verified_non_reparse_child(_entry: &fs::DirEntry) -> bool {
    false
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn policy(root: &Path) -> Policy {
        let mut policy = Policy::uniform(Access::Read);
        for pattern in ["**/.env", "**/*.pem", "**/private"] {
            policy
                .deny_globs
                .push(root.join(pattern).to_str().unwrap().to_owned());
        }
        policy
    }

    #[test]
    fn snapshots_refresh_hidden_matches_and_mask_link_targets() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let root = dir.join("repo");
        let deep = root.join(".git/子目录");
        let private = deep.join("private");
        fs::create_dir_all(&private).unwrap();
        let key = dir.join("key");
        fs::write(&key, []).unwrap();
        symlink(&key, deep.join("alias.pem")).unwrap();
        let secret = deep.join(".env");
        let mut policy = policy(&root);
        policy
            .deny_globs
            .push(format!("{}//.git/**/.env", root.display()));
        policy
            .rules
            .push(Rule::exact(private.join("child"), Access::Write));
        let compiled = policy.compile().unwrap();
        let first = compiled.process_snapshot().unwrap().compile().unwrap();
        assert_eq!(first.access(&key), Access::Deny);
        assert_eq!(first.access(&private.join("child")), Access::Deny);
        assert_eq!(first.access(&secret), Access::Read);
        fs::write(&secret, []).unwrap();
        let next = compiled.process_snapshot().unwrap().compile().unwrap();
        assert_eq!(next.access(&secret), Access::Deny);
        assert_eq!(next.access(&deep.join("public")), Access::Read);
    }

    #[test]
    fn scan_rejects_aliased_prefixes_and_non_unicode_names() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let root = dir.join("root");
        let alias = dir.join("alias");
        fs::create_dir(&root).unwrap();
        symlink(&root, &alias).unwrap();
        assert!(matches!(
            policy(&alias).compile().unwrap().process_snapshot(),
            Err(Error::Unsupported(_))
        ));
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::ffi::OsStrExt;
            fs::write(root.join(std::ffi::OsStr::from_bytes(b"bad\xff")), []).unwrap();
            assert!(matches!(
                policy(&root).compile().unwrap().process_snapshot(),
                Err(Error::Invalid(_))
            ));
            assert!(policy(&dir).compile().unwrap().process_snapshot().is_err());
        }
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use std::{os::windows::fs::MetadataExt, process::Command};
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

    fn canonical_tempdir() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let root = path::canonical_policy_path(temp.path()).unwrap();
        (temp, root)
    }

    fn make_junction(link: &Path, target: &Path) {
        let status = Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .status()
            .unwrap();
        assert!(
            status.success(),
            "mklink /J failed for {link:?} -> {target:?}"
        );
    }

    fn policy(root: &Path) -> Policy {
        let mut policy = Policy::uniform(Access::Read);
        for pattern in [r"**\.env", r"**\*.pem", r"**\private"] {
            policy
                .deny_globs
                .push(root.join(pattern).to_str().unwrap().to_owned());
        }
        policy
    }

    #[test]
    fn windows_snapshot_matches_host_access_across_case_unicode_hidden_and_fresh_updates() {
        let (_temp, dir) = canonical_tempdir();
        let root = dir.join("Repo");
        let deep = root.join(".git").join("SubDir").join("子目录");
        let private = deep.join("PrIvAtE");
        fs::create_dir_all(&private).unwrap();

        let files = [
            deep.join("Straße.PEM"),
            deep.join("café.pem"),
            deep.join("𐐨.pem"),
            deep.join(".hidden.pem"),
            deep.join("a.pem.bak"),
            deep.join("public.txt"),
            root.join("MiXeD.PeM"),
            root.join("x"),
            private.join("child.txt"),
        ];
        for file in &files {
            fs::write(file, b"data").unwrap();
        }
        let fresh_secret = deep.join(".ENV");

        // Exercise mixed-case root spelling plus forward/repeated separators.
        let lowered_root = PathBuf::from(root.to_str().unwrap().to_ascii_lowercase());
        let mut pol = policy(&lowered_root);
        pol.deny_globs
            .push(format!("{}//.git//**/.env", root.display()));
        pol.rules
            .push(Rule::exact(private.join("child.txt"), Access::Write));

        let host = pol.compile().unwrap();
        let first = host.process_snapshot().unwrap().compile().unwrap();
        for file in &files {
            assert_eq!(
                first.access(file),
                host.access(file),
                "host/snapshot mismatch for {file:?}"
            );
        }
        assert_eq!(first.access(&private.join("child.txt")), Access::Deny);
        assert_eq!(first.access(&deep.join("Straße.PEM")), Access::Deny);
        assert_eq!(first.access(&deep.join("𐐨.pem")), Access::Deny);
        assert_eq!(first.access(&deep.join("a.pem.bak")), Access::Read);
        assert_eq!(first.access(&fresh_secret), Access::Read);

        fs::write(&fresh_secret, b"secret").unwrap();
        let next = host.process_snapshot().unwrap().compile().unwrap();
        assert_eq!(next.access(&fresh_secret), Access::Deny);
        assert_eq!(next.access(&fresh_secret), host.access(&fresh_secret));
    }

    #[test]
    fn windows_snapshot_rejects_junction_prefixes_skips_nonmatching_and_denies_matching_targets() {
        let (_temp, dir) = canonical_tempdir();
        let real_root = dir.join("real");
        let nested = real_root.join("nested");
        fs::create_dir_all(&nested).unwrap();

        let alias_root = dir.join("alias");
        make_junction(&alias_root, &real_root);

        // Junction as root or ancestor of root must be rejected fail-closed.
        assert!(matches!(
            policy(&alias_root).compile().unwrap().process_snapshot(),
            Err(Error::Unsupported(_))
        ));
        assert!(matches!(
            policy(&alias_root.join("nested"))
                .compile()
                .unwrap()
                .process_snapshot(),
            Err(Error::Unsupported(_))
        ));

        // Non-matching junction inside scanned tree must not be traversed.
        let outside_unmatched = dir.join("outside_unmatched");
        fs::create_dir(&outside_unmatched).unwrap();
        let outside_env = outside_unmatched.join(".env");
        fs::write(&outside_env, b"secret").unwrap();
        let unmatched_link = nested.join("link");
        make_junction(&unmatched_link, &outside_unmatched);

        // Matching junction inside scanned tree must deny its canonical target.
        let outside_matched = dir.join("outside_matched");
        fs::create_dir(&outside_matched).unwrap();
        let outside_child = outside_matched.join("secret.txt");
        fs::write(&outside_child, b"secret").unwrap();
        let matched_link = nested.join("private");
        make_junction(&matched_link, &outside_matched);

        // Confirm DirEntry on Windows marks junctions as reparse points and not ordinary dirs.
        let mut saw_junction = false;
        for entry in fs::read_dir(&nested).unwrap() {
            let entry = entry.unwrap();
            if entry.file_name() == "link" {
                saw_junction = true;
                assert!(!entry.file_type().unwrap().is_dir());
                assert_ne!(
                    entry.metadata().unwrap().file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT,
                    0
                );
            }
        }
        assert!(saw_junction);

        let snapshot = policy(&real_root)
            .compile()
            .unwrap()
            .process_snapshot()
            .unwrap()
            .compile()
            .unwrap();
        assert_eq!(snapshot.access(&outside_env), Access::Read);
        assert_eq!(snapshot.access(&outside_matched), Access::Deny);
        assert_eq!(snapshot.access(&outside_child), Access::Deny);
    }
}
