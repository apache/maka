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

//! Git Bash discovery for the Windows Bash tool shell preference.

#[cfg(any(windows, test))]
use std::ffi::OsString;
#[cfg(any(windows, test))]
use std::path::{Path, PathBuf};

/// Existing Git for Windows bash launchers, in preference order.
pub(crate) async fn git_bash_candidates() -> Vec<String> {
    #[cfg(not(windows))]
    {
        Vec::new()
    }
    #[cfg(windows)]
    {
        match tokio::task::spawn_blocking(blocking_git_bash_candidates).await {
            Ok(candidates) => candidates,
            Err(error) => {
                tracing::warn!(%error, "Git Bash candidate discovery task failed");
                Vec::new()
            }
        }
    }
}

#[cfg(windows)]
fn blocking_git_bash_candidates() -> Vec<String> {
    collect_git_bash(|name| std::env::var_os(name), |path| path.is_file())
}

#[cfg(any(windows, test))]
fn dedupe_key(text: &str) -> String {
    #[cfg(windows)]
    {
        text.replace('/', "\\").to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        text.to_owned()
    }
}

#[cfg(any(windows, test))]
fn collect_git_bash(
    env: impl Fn(&str) -> Option<OsString>,
    is_file: impl Fn(&Path) -> bool,
) -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    let mut push = |path: PathBuf| {
        if !is_file(&path) {
            return;
        }
        let text = path.to_string_lossy().into_owned();
        let key = dedupe_key(&text);
        if !candidates
            .iter()
            .any(|existing| dedupe_key(existing) == key)
        {
            candidates.push(text);
        }
    };
    for (variable, parts) in [
        ("ProgramFiles", &["Git"][..]),
        ("ProgramFiles(x86)", &["Git"][..]),
        ("LOCALAPPDATA", &["Programs", "Git"][..]),
        ("USERPROFILE", &["scoop", "apps", "git", "current"][..]),
        (
            "PROGRAMDATA",
            &["chocolatey", "lib", "git", "tools", "Git"][..],
        ),
    ] {
        let Some(root) = env(variable) else {
            continue;
        };
        let mut root = PathBuf::from(root);
        for part in parts {
            root.push(part);
        }
        push(root.join("bin").join("bash.exe"));
        push(root.join("usr").join("bin").join("bash.exe"));
    }
    if let Some(path) = env("PATH") {
        for directory in std::env::split_paths(&path) {
            if directory.as_os_str().is_empty() || !is_file(&directory.join("git.exe")) {
                continue;
            }
            if let Some(root) = directory.parent() {
                push(root.join("bin").join("bash.exe"));
                push(root.join("usr").join("bin").join("bash.exe"));
            }
            push(directory.join("bash.exe"));
        }
    }
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use tempfile::TempDir;

    fn write_file(path: &Path) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent");
        }
        std::fs::write(path, b"").expect("write file");
    }

    fn fake_env(pairs: &[(&str, &Path)]) -> HashMap<String, OsString> {
        pairs
            .iter()
            .map(|(name, path)| ((*name).to_owned(), path.as_os_str().to_owned()))
            .collect()
    }

    #[test]
    fn collects_existing_git_bash_installs_in_preference_order() {
        let dir = TempDir::new().expect("temp dir");
        let program_files = dir.path().join("Program Files");
        let local_app_data = dir.path().join("Local");
        let profile = dir.path().join("Home");
        let path_root = dir.path().join("PortableGit");
        let path_cmd = path_root.join("cmd");

        let pf_bash = program_files.join("Git").join("bin").join("bash.exe");
        write_file(&pf_bash);
        let local_bash = local_app_data
            .join("Programs")
            .join("Git")
            .join("usr")
            .join("bin")
            .join("bash.exe");
        write_file(&local_bash);
        let scoop_bash = profile
            .join("scoop")
            .join("apps")
            .join("git")
            .join("current")
            .join("bin")
            .join("bash.exe");
        write_file(&scoop_bash);
        write_file(&path_cmd.join("git.exe"));
        let path_bash = path_root.join("bin").join("bash.exe");
        write_file(&path_bash);
        let path_dir = std::env::join_paths([path_cmd]).expect("join PATH");

        let env = fake_env(&[
            ("ProgramFiles", &program_files),
            ("LOCALAPPDATA", &local_app_data),
            ("USERPROFILE", &profile),
        ]);
        let candidates = collect_git_bash(
            |name| {
                if name == "PATH" {
                    Some(path_dir.clone())
                } else {
                    env.get(name).cloned()
                }
            },
            |path| path.is_file(),
        );
        assert_eq!(
            candidates,
            vec![
                pf_bash.to_string_lossy().into_owned(),
                local_bash.to_string_lossy().into_owned(),
                scoop_bash.to_string_lossy().into_owned(),
                path_bash.to_string_lossy().into_owned(),
            ]
        );
    }

    #[test]
    fn omits_missing_installs_and_duplicates() {
        let dir = TempDir::new().expect("temp dir");
        let program_files = dir.path().join("pf");
        let git_root = program_files.join("Git");
        let bash = git_root.join("usr").join("bin").join("bash.exe");
        write_file(&bash);
        let bin_dir = git_root.join("usr").join("bin");
        write_file(&bin_dir.join("git.exe"));
        let path_dir = std::env::join_paths([bin_dir.clone(), bin_dir]).expect("join PATH");
        let env = fake_env(&[
            ("ProgramFiles", &program_files),
            ("ProgramFiles(x86)", &program_files),
        ]);

        let candidates = collect_git_bash(
            |name| {
                if name == "PATH" {
                    Some(path_dir.clone())
                } else {
                    env.get(name).cloned()
                }
            },
            |path| path.is_file(),
        );
        assert_eq!(candidates, vec![bash.to_string_lossy().into_owned()]);
    }
}
