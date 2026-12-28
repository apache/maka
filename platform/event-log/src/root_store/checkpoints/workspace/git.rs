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

use super::*;
use crate::checkpoints::workspace::{GitSnapshot, git_config, remote_url};
use std::{
    fs::{self, File},
    process::{Command, Stdio},
};

type Stamps = BTreeMap<String, String>;

pub(super) struct Capture {
    source: Dir,
    before: Stamps,
    pub tracked: BTreeSet<String>,
    scratch: std::path::PathBuf,
    remotes: BTreeMap<String, String>,
}

fn inspect(dir: &Dir, prefix: &str, stamps: &mut Stamps) -> Result<(), StoreError> {
    for entry in dir.entries()? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| invalid("invalid Git metadata path"))?;
        let path = format!("{prefix}{name}");
        if matches!(
            path.as_str(),
            "MERGE_HEAD"
                | "REBASE_HEAD"
                | "CHERRY_PICK_HEAD"
                | "REVERT_HEAD"
                | "BISECT_START"
                | "rebase-apply"
                | "rebase-merge"
                | "sequencer"
                | "shallow"
                | "commondir"
                | "worktrees"
                | "modules"
                | "reftable"
                | "info/grafts"
                | "objects/info/alternates"
                | "objects/info/http-alternates"
                | "info/sparse-checkout"
        ) || name.ends_with(".lock")
            || name.ends_with(".promisor")
            || name.starts_with("sharedindex.")
        {
            return Err(invalid("unsupported or busy checkpoint Git repository"));
        }
        if prefix.is_empty()
            && !matches!(
                name.as_str(),
                "config" | "index" | "HEAD" | "packed-refs" | "refs" | "info" | "objects"
            )
        {
            continue;
        }
        relative(&path)?;
        if prefix.starts_with("objects/") && entry.file_type()?.is_file() {
            continue;
        }
        let meta = dir.symlink_metadata(&name)?;
        if meta.is_dir() {
            if path.split('/').count() > 64 {
                return Err(invalid("Git metadata is too deeply nested"));
            }
            inspect(&dir.open_dir_nofollow(&name)?, &format!("{path}/"), stamps)?;
        } else if !meta.is_file() {
            return Err(invalid(
                "Git metadata must not contain links or special files",
            ));
        }
        if !path.starts_with("objects/") && !path.starts_with("info/") {
            stamps.insert(path, stamp(&meta)?);
        }
    }
    Ok(())
}

fn git(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    command
        .current_dir(dir)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("GIT_DIR", dir.join(".git"))
        .env("GIT_WORK_TREE", dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(args)
        .stdin(Stdio::null());
    command
}

fn run(cmd: &mut Command) -> Result<String, StoreError> {
    let result = cmd.output()?;
    if !result.status.success() || !result.stderr.is_empty() {
        let action = cmd.get_args().next().unwrap_or_default().to_string_lossy();
        return Err(invalid(format!(
            "checkpoint Git {action} rejected repository ({})",
            result.status
        )));
    }
    String::from_utf8(result.stdout).map_err(|_| invalid("non-UTF8 Git metadata"))
}

fn oid(text: &str) -> Result<&str, StoreError> {
    if text.len() != 40 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid("expected Git SHA-1 object ID"));
    }
    Ok(text)
}

fn remotes(dir: &Path, config: File) -> Result<BTreeMap<String, String>, StoreError> {
    let mut remotes = BTreeMap::new();
    let settings = run(git(
        dir,
        &["config", "--file", "-", "--no-includes", "--null", "--list"],
    )
    .stdin(config))?;
    for record in settings.split_terminator('\0') {
        let (key, value) = record.split_once('\n').unwrap_or((record, ""));
        if key.starts_with("extensions.")
            || key.ends_with(".promisor")
            || key.ends_with(".partialclonefilter")
            || key == "core.worktree"
            || key == "core.sparsecheckout"
            || key == "core.splitindex"
            || key == "core.bare" && value != "false"
        {
            return Err(invalid(
                "unsupported checkpoint Git repository configuration",
            ));
        }
        if let Some(name) = key
            .strip_prefix("remote.")
            .and_then(|n| n.strip_suffix(".url"))
            && let Some(address) = remote_url(value)
            && remotes.insert(name.into(), address).is_some()
        {
            return Err(invalid("multiple checkpoint Git fetch URLs"));
        }
    }
    Ok(remotes)
}

fn stage_metadata(
    source: &Dir,
    before: &Stamps,
    temp: &Path,
) -> Result<BTreeMap<String, String>, StoreError> {
    let metadata = temp.join(".git");
    fs::create_dir_all(metadata.join("objects"))?;
    fs::create_dir(metadata.join("refs"))?;
    // Repository config can invoke helpers. Git operates only on private metadata.
    let mut config = None;
    for path in before.keys() {
        if path == "objects" || path == "info" {
            continue;
        }
        let (parent, name) = parent(source, path)?;
        let target = metadata.join(path);
        if parent.symlink_metadata(&name)?.is_dir() {
            fs::create_dir_all(target)?;
        } else {
            let mut options = OpenOptions::new();
            options.read(true).follow(FollowSymlinks::No);
            #[cfg(unix)]
            {
                use cap_std::fs::OpenOptionsExt;
                options.custom_flags(libc::O_NONBLOCK);
            }
            let mut file = parent.open_with(&name, &options)?;
            if !file.metadata()?.is_file() {
                return Err(invalid("Git metadata must be regular"));
            }
            if path == "config" {
                config = Some(file.into_std());
            } else {
                std::io::copy(&mut file, &mut File::create_new(target)?)?;
            }
        }
    }
    let remotes = remotes(
        temp,
        config.ok_or_else(|| invalid("missing checkpoint Git config"))?,
    )?;
    fs::write(temp.join("config"), git_config(&remotes)?)?;
    Ok(remotes)
}

impl Capture {
    pub(super) fn open(
        dir: &Dir,
        root: &Path,
        scratch: std::path::PathBuf,
    ) -> Result<Self, StoreError> {
        let source = dir.open_dir_nofollow(".git").map_err(|e| {
            invalid(format!(
                "expected standalone checkpoint Git repository: {e}"
            ))
        })?;
        let mut before = Stamps::new();
        inspect(&source, "", &mut before)?;
        if !["HEAD", "index", "config", "refs", "objects"]
            .iter()
            .all(|p| before.contains_key(*p))
        {
            return Err(invalid("incomplete checkpoint Git repository"));
        }
        fs::create_dir(&scratch)?;
        let temp = scratch.as_path();
        let remotes = stage_metadata(&source, &before, temp)?;
        let objects = root.join(".git/objects");
        let separator = if cfg!(windows) { b';' } else { b':' };
        if objects.as_os_str().as_encoded_bytes().contains(&separator) {
            return Err(invalid("nonportable Git object path"));
        }
        let from_source = |args: &[&str]| {
            let mut command = git(temp, args);
            command.env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &objects);
            command
        };
        let head = run(&mut from_source(&[
            "rev-parse",
            "--verify",
            "HEAD^{commit}",
        ]))?;
        let head = oid(head.trim())?;
        let mut roots = vec![head.to_owned()];
        let reference = fs::read_to_string(temp.join(".git/HEAD"))?;
        let mut refs = String::new();
        let reference = reference.trim_end();
        let mut current = reference == head;
        for line in run(&mut from_source(&[
            "for-each-ref",
            "--format=%(objectname) %(refname)%09%(symref)",
            "refs/heads/",
            "refs/tags/",
            "refs/replace/",
            "refs/bisect/",
        ]))?
        .lines()
        {
            let line = line
                .strip_suffix('\t')
                .ok_or_else(|| invalid("unsupported symbolic Git reference"))?;
            let (id, name) = line
                .split_once(' ')
                .ok_or_else(|| invalid("invalid Git reference"))?;
            if !name.starts_with("refs/heads/") && !name.starts_with("refs/tags/") {
                return Err(invalid("unsupported checkpoint Git reference"));
            }
            roots.push(oid(id)?.to_owned());
            if reference.strip_prefix("ref: ") == Some(name)
                && name.starts_with("refs/heads/")
                && id == head
            {
                current = true;
            }
            refs.push_str(line);
            refs.push('\n');
        }
        if !current {
            return Err(invalid("unsupported checkpoint Git HEAD"));
        }
        fs::write(temp.join("HEAD"), format!("{reference}\n"))?;
        fs::write(temp.join("packed-refs"), refs)?;
        let list = ["ls-files", "-v", "--stage", "-z"];
        let staged = run(&mut from_source(&list))?;
        let mut tracked = BTreeSet::new();
        let mut portable_paths = BTreeSet::new();
        for item in staged.split_terminator('\0') {
            let (state, path) = item
                .split_once('\t')
                .ok_or_else(|| invalid("invalid Git index entry"))?;
            relative(path)?;
            if !(state.starts_with("H 100644 ") || state.starts_with("H 100755 "))
                || !state.ends_with(" 0")
                || path.split('/').any(|p| secret(p) || excluded(p))
            {
                return Err(invalid(
                    "unsupported or excluded checkpoint Git index entry",
                ));
            }
            if !portable_paths.insert(path.to_lowercase()) {
                return Err(invalid("checkpoint Git index path collision"));
            }
            tracked.insert(path.to_owned());
        }
        let tree = run(&mut from_source(&["write-tree"]))?;
        roots.push(oid(tree.trim())?.to_owned());
        let index = temp.join("index");
        run(from_source(&["read-tree", tree.trim()]).env("GIT_INDEX_FILE", &index))?;
        if run(from_source(&list).env("GIT_INDEX_FILE", &index))? != staged {
            return Err(invalid("checkpoint cannot represent Git index flags"));
        }
        fs::write(temp.join("roots"), roots.join("\n") + "\n")?;
        Ok(Self {
            source,
            before,
            tracked,
            scratch,
            remotes,
        })
    }

    pub(super) fn validate(&self, dir: &Dir) -> Result<(), StoreError> {
        let mut after = Stamps::new();
        inspect(&self.source, "", &mut after)?;
        if self.before != after
            || stamp(&self.source.dir_metadata()?)? != stamp(&dir.symlink_metadata(".git")?)?
        {
            return Err(invalid("checkpoint Git metadata changed during capture"));
        }
        Ok(())
    }

    pub(super) fn publish(
        &mut self,
        root: &Path,
        objects: &Objects,
    ) -> Result<GitSnapshot, StoreError> {
        let temp = self.scratch.as_path();
        run(git(
            temp,
            &[
                "pack-objects",
                "--stdout",
                "--revs",
                "--quiet",
                "--threads=2",
            ],
        )
        .env(
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            root.join(".git/objects"),
        )
        .stdin(File::open(temp.join("roots"))?)
        .stdout(File::create_new(temp.join("data.pack"))?))?;
        let id = run(&mut git(
            temp,
            &["index-pack", "--strict", "--threads=2", "data.pack"],
        ))?;
        let pack_id = oid(id.trim())?.to_owned();
        let publish = |name: &str| {
            let path = temp.join(name);
            let mut file = File::open(&path)?;
            let reference = objects::measure(&mut file)?;
            if !objects.has(&reference)? {
                if objects.is_local() {
                    file.sync_all()?;
                }
                objects.link_staged(&path, &reference)?;
            }
            Ok::<_, StoreError>(reference)
        };
        publish("config")?;
        Ok(GitSnapshot {
            head: publish("HEAD")?,
            refs: publish("packed-refs")?,
            index: publish("index")?,
            pack_id,
            pack: publish("data.pack")?,
            pack_index: publish("data.idx")?,
            remotes: std::mem::take(&mut self.remotes),
        })
    }
}
