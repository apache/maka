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
        let mut pending: Vec<_> = roots.into_iter().collect();
        while let Some(directory) = pending.pop() {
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
            if !path::compare(&materialized(&directory)?, &directory).is_eq() {
                return Err(Error::Unsupported(
                    "deny glob directory prefix must be materialized on the execution Host".into(),
                ));
            }
            #[cfg(target_os = "linux")]
            let mut buffer = directory
                .into_os_string()
                .into_string()
                .map_err(|_| Error::Invalid("policy path is not Unicode".into()))?;
            #[cfg(target_os = "linux")]
            let prefix = buffer.len();
            for entry in entries {
                let entry = entry?;
                let kind = entry.file_type()?;
                #[cfg(target_os = "linux")]
                let (candidate, matched) = {
                    // Linux read_dir omits dot segments and names cannot contain
                    // '/' or NUL. The prefix was built from validated components.
                    let name = entry.file_name();
                    let name = name
                        .to_str()
                        .ok_or_else(|| Error::Invalid("policy path is not Unicode".into()))?;
                    buffer.truncate(prefix);
                    buffer.push('/');
                    buffer.push_str(name);
                    let matched = self.denied.is_match(&buffer);
                    if !matched && !kind.is_dir() {
                        continue;
                    }
                    (PathBuf::from(&buffer), matched)
                };
                #[cfg(not(target_os = "linux"))]
                let (candidate, matched) = {
                    let candidate = entry.path();
                    path::validate(&candidate)?;
                    let text = path::glob_text(candidate.to_str().ok_or_else(|| {
                        Error::Invalid("deny glob scan encountered a non-Unicode path".into())
                    })?)?;
                    (candidate, self.denied.is_match(text))
                };
                if matched {
                    // Binding a symlink itself is not safe on either native
                    // backend. Mask its resolved target, including aliases.
                    denied.insert(materialized(&candidate)?);
                } else if kind.is_dir() {
                    pending.push(candidate);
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

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::{Network, Sandbox, launch::Launch};
    use std::os::unix::{ffi::OsStrExt, fs::symlink};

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
    fn scan_rejects_non_unicode_names_and_aliased_prefixes() {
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
        fs::write(root.join(std::ffi::OsStr::from_bytes(b"bad\xff")), []).unwrap();
        assert!(matches!(
            policy(&root).compile().unwrap().process_snapshot(),
            Err(Error::Invalid(_))
        ));
        assert!(policy(&dir).compile().unwrap().process_snapshot().is_err());
    }

    #[test]
    fn literal_prefixes_and_long_sibling_names_match_host_access() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let dir = root.join("repo");
        fs::create_dir(&dir).unwrap();
        let outside = root.join("external");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join(std::ffi::OsStr::from_bytes(b"bad\xff")), []).unwrap();
        symlink(&outside, dir.join("link")).unwrap();
        let mut policy = Policy::uniform(Access::Read);
        policy
            .deny_globs
            .push(format!("{}//repo//**/*.pem", root.display()));
        let files = [
            "a-long-文件.pem",
            "x",
            ".hidden.pem",
            "a.pem.bak",
            "a\\b.pem",
        ];
        for file in files {
            fs::write(dir.join(file), []).unwrap();
        }
        let host = policy.compile().unwrap();
        let snapshot = host.process_snapshot().unwrap().compile().unwrap();
        for file in files {
            let candidate = dir.join(file);
            assert_eq!(snapshot.access(&candidate), host.access(&candidate));
        }
    }

    #[test]
    #[ignore = "manual release benchmark requiring git and bubblewrap"]
    fn benchmark_glob_prepare() {
        use std::{hint::black_box, process::Command, time::Instant};

        for shape in ["git", "node_modules", "deep"] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().canonicalize().unwrap();
            let mut leaf = root.clone();
            for i in 0..512 {
                leaf = match shape {
                    "git" => root.join(format!("src/module-{i}")),
                    "node_modules" => root.join(format!("node_modules/pkg-{i}/dist")),
                    _ if i % 32 == 0 => root.join(format!("branch-{i}")),
                    _ => leaf.join("nested"),
                };
                fs::create_dir_all(&leaf).unwrap();
                for j in 0..64 {
                    fs::write(leaf.join(format!("file-{j}.js")), []).unwrap();
                }
            }
            if shape == "git" {
                for args in [["init", "-q"], ["add", "-A"]] {
                    assert!(
                        Command::new("git")
                            .args(args)
                            .current_dir(&root)
                            .status()
                            .unwrap()
                            .success()
                    );
                }
            }
            let secret = leaf.join(".env");
            fs::write(&secret, []).unwrap();
            let filesystem = policy(&root);
            let compiled = filesystem.compile().unwrap();
            let sandbox = Sandbox::Managed {
                filesystem,
                network: Network::Denied,
            };
            let mut scan = Vec::new();
            let mut prepare = Vec::new();
            for _ in 0..8 {
                let start = Instant::now();
                let snapshot = black_box(compiled.process_snapshot().unwrap());
                scan.push(start.elapsed().as_nanos());
                assert_eq!(snapshot.compile().unwrap().access(&secret), Access::Deny);
                let start = Instant::now();
                let Launch::Wrapped {
                    args, files, lease, ..
                } = sandbox.prepare(&root).unwrap()
                else {
                    panic!("expected managed launch");
                };
                prepare.push(start.elapsed().as_nanos());
                assert!(args.iter().any(|arg| arg == secret.as_os_str()));
                drop(files);
                lease.finish().unwrap();
            }
            scan[1..].sort_unstable();
            prepare[1..].sort_unstable();
            println!(
                "shape={shape} scan_ns={} prepare_ns={}",
                scan[4], prepare[4]
            );
        }
    }
}
