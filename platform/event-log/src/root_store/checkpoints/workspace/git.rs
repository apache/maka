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
use crate::checkpoints::workspace::{
    GitPack, GitSnapshot, MAX_HISTORY_PACKS, remote_name, remote_url,
};
use std::io::{BufReader, Seek};
use std::time::{Duration, Instant};
use std::{
    fs::{self, File},
    process::{Command, Stdio},
};

type Stamps = BTreeMap<String, String>;

pub(super) struct Capture<'a> {
    source: Dir,
    before: Stamps,
    pub tracked: BTreeSet<String>,
    scratch: std::path::PathBuf,
    head: String,
    roots: BTreeSet<String>,
    staged_tree: String,
    cancel: &'a CancellationToken,
}

fn inspect(dir: &Dir, prefix: &str, stamps: &mut Stamps) -> Result<(), StoreError> {
    for entry in dir.entries()? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| invalid("invalid Git metadata path"))?;
        // Git can read a differently cased info directory on case-insensitive volumes.
        let path = if prefix.is_empty() && name.eq_ignore_ascii_case("info") {
            "info".to_owned()
        } else {
            format!("{prefix}{name}")
        };
        if path.eq_ignore_ascii_case("info/attributes") {
            return Err(StoreError::CheckpointGitAttributesUnsupported);
        }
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
                path.as_str(),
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
    command.env_clear();
    if let Some(tmp) = std::env::var_os("TMPDIR") {
        command.env("TMPDIR", tmp);
    }
    command
        .current_dir(dir)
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

fn run(cmd: &mut Command, cancel: &CancellationToken) -> Result<String, StoreError> {
    let mut output = tempfile::tempfile()?;
    execute(cmd.stdout(output.try_clone()?), cancel)?;
    output.rewind()?;
    let mut text = String::new();
    output.read_to_string(&mut text)?;
    Ok(text)
}

fn execute(cmd: &mut Command, cancel: &CancellationToken) -> Result<(), StoreError> {
    let action = cmd
        .get_args()
        .next()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    if cancel.is_cancelled() {
        return Err(invalid("checkpoint Git cancelled"));
    }
    // Keep pipe capacity out of the wait loop, even for a large index or pack.
    let mut errors = tempfile::tempfile()?;
    let mut child = cmd.stderr(errors.try_clone()?).spawn()?;
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if cancel.is_cancelled() || started.elapsed() >= Duration::from_secs(180) {
            let killed = child.kill();
            child.wait()?;
            killed?;
            let reason = if cancel.is_cancelled() {
                "cancelled"
            } else {
                "timed out"
            };
            return Err(invalid(format!("checkpoint Git {action} {reason}")));
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    if !status.success() {
        errors.rewind()?;
        let mut snippet = Vec::new();
        errors.take(512).read_to_end(&mut snippet)?;
        let reason = String::from_utf8_lossy(&snippet).replace(char::is_control, " ");
        return Err(invalid(format!(
            "checkpoint Git {action} failed ({status}): {reason}"
        )));
    }
    Ok(())
}

fn oid(text: &str) -> Result<&str, StoreError> {
    if text.len() != 40 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid("expected Git SHA-1 object ID"));
    }
    Ok(text)
}

fn safe_config(dir: &Path, config: File, cancel: &CancellationToken) -> Result<String, StoreError> {
    let (mut filemode, mut autocrlf, mut eol) = ("true", "false", "native");
    let mut remotes = BTreeMap::<String, String>::new();
    let settings = run(
        git(
            dir,
            &["config", "--file", "-", "--no-includes", "--null", "--list"],
        )
        .stdin(config),
        cancel,
    )?;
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
        match key {
            "core.attributesfile" => return Err(StoreError::CheckpointGitAttributesUnsupported),
            "core.filemode" => filemode = value,
            "core.autocrlf" => autocrlf = value,
            "core.eol" => eol = value,
            _ => {}
        }
        if let Some(name) = key
            .strip_prefix("remote.")
            .and_then(|n| n.strip_suffix(".url"))
            && remote_name(name)
            && let Some(address) = remote_url(value)
            && remotes.insert(name.into(), address).is_some()
        {
            return Err(invalid("multiple checkpoint Git fetch URLs"));
        }
    }
    if !matches!(filemode, "true" | "false")
        || !matches!(autocrlf, "true" | "false" | "input")
        || !matches!(eol, "lf" | "crlf" | "native")
    {
        return Err(invalid("unsupported checkpoint Git working tree settings"));
    }
    let mut config = format!(
        "[core]\n\trepositoryformatversion = 0\n\tbare = false\n\tfilemode = {filemode}\n\tautocrlf = {autocrlf}\n\teol = {eol}\n"
    );
    for (name, url) in remotes {
        config.push_str(&format!(
            "[remote \"{name}\"]\n\turl = {url}\n\tfetch = +refs/heads/*:refs/remotes/{name}/*\n"
        ));
    }
    validate_config(config.as_bytes())?;
    Ok(config)
}

fn stage_metadata(
    source: &Dir,
    before: &Stamps,
    temp: &Path,
    cancel: &CancellationToken,
) -> Result<(), StoreError> {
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
    let config = safe_config(
        temp,
        config.ok_or_else(|| invalid("missing checkpoint Git config"))?,
        cancel,
    )?;
    fs::write(temp.join("config"), config)?;
    Ok(())
}

impl<'a> Capture<'a> {
    pub(super) fn open(
        dir: &Dir,
        root: &Path,
        scratch: std::path::PathBuf,
        cancel: &'a CancellationToken,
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
        stage_metadata(&source, &before, temp, cancel)?;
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
        let run = |cmd: &mut Command| run(cmd, cancel);
        let head = run(&mut from_source(&[
            "rev-parse",
            "--verify",
            "HEAD^{commit}",
        ]))?;
        let head = oid(head.trim())?;
        let mut roots = BTreeSet::from([head.to_owned()]);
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
            roots.insert(oid(id)?.to_owned());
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
        let staged_tree = oid(tree.trim())?.to_owned();
        let index = temp.join("index");
        run(from_source(&["read-tree", tree.trim()]).env("GIT_INDEX_FILE", &index))?;
        if run(from_source(&list).env("GIT_INDEX_FILE", &index))? != staged {
            return Err(invalid("checkpoint cannot represent Git index flags"));
        }
        Ok(Self {
            source,
            before,
            tracked,
            scratch,
            head: head.to_owned(),
            roots,
            staged_tree,
            cancel,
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

    fn previous(
        &self,
        objects: &Objects,
        base: Option<&Head>,
        source: &Path,
    ) -> Result<(Vec<GitPack>, BTreeSet<String>), StoreError> {
        let Some(base) = base else {
            return Ok(Default::default());
        };
        let Some(workspace) = objects.manifest(&base.manifest)?.workspace else {
            return Ok(Default::default());
        };
        let inventory: Inventory =
            serde_json::from_reader(BufReader::new(objects.read(&workspace.inventory)?))?;
        let Some(repo) = inventory.git else {
            return Ok(Default::default());
        };
        if repo.packs.len() >= MAX_HISTORY_PACKS {
            return Ok(Default::default());
        }
        let mut head = String::new();
        objects.read(&repo.head)?.read_to_string(&mut head)?;
        let mut refs = String::new();
        objects.read(&repo.refs)?.read_to_string(&mut refs)?;
        let mut old = BTreeSet::new();
        let mut tip = head.trim_end();
        for line in refs.lines() {
            let (id, name) = line
                .split_once(' ')
                .ok_or_else(|| invalid("invalid retained Git refs"))?;
            if tip.strip_prefix("ref: ") == Some(name) {
                tip = id;
            }
            old.insert(oid(id)?.to_owned());
        }
        old.insert(oid(tip)?.to_owned());
        // Reuse only history still reachable after a ref deletion or rewrite.
        // Never carry an old index pack into a later publication.
        for missing in old.difference(&self.roots) {
            if missing != tip {
                return Ok(Default::default());
            }
            // After a reset and prune the old tip may no longer exist locally.
            let mut input = tempfile::tempfile()?;
            writeln!(input, "{tip}")?;
            input.rewind()?;
            let kind = run(
                git(&self.scratch, &["cat-file", "--batch-check=%(objecttype)"])
                    .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", source)
                    .stdin(input),
                self.cancel,
            )?;
            if kind.trim() != "commit" {
                return Ok(Default::default());
            }
            let mut cmd = git(
                &self.scratch,
                &["rev-list", "--max-count=1", tip, "--not", &self.head, "--"],
            );
            cmd.env("GIT_ALTERNATE_OBJECT_DIRECTORIES", source);
            if !run(&mut cmd, self.cancel)?.is_empty() {
                return Ok(Default::default());
            }
        }
        if objects.is_local() {
            for pack in &repo.packs {
                objects.read(&pack.pack)?;
                objects.read(&pack.pack_index)?;
            }
        }
        Ok((repo.packs, old))
    }

    fn staged_objects(&self, source: &Path) -> Result<BTreeSet<String>, StoreError> {
        // Passing a bare index tree to pack-objects --revs can include the
        // entire tree. List just the changed subtrees and blobs, plus its root.
        let diff = run(
            git(
                &self.scratch,
                &[
                    "diff-tree",
                    "--raw",
                    "--no-renames",
                    "--no-abbrev",
                    "-r",
                    "-t",
                    "HEAD^{tree}",
                    &self.staged_tree,
                    "--",
                ],
            )
            .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", source),
            self.cancel,
        )?;
        let mut changed = BTreeSet::new();
        for line in diff.lines() {
            let id = line
                .split_whitespace()
                .nth(3)
                .ok_or_else(|| invalid("missing Git diff object"))?;
            let id = oid(id)?;
            if id != "0000000000000000000000000000000000000000" {
                changed.insert(id.to_owned());
            }
        }
        if !diff.is_empty() {
            changed.insert(self.staged_tree.clone());
        }
        Ok(changed)
    }

    pub(super) fn publish(
        &self,
        root: &Path,
        objects: &Objects,
        base: Option<&Head>,
    ) -> Result<GitSnapshot, StoreError> {
        let temp = &self.scratch;
        let source = root.join(".git/objects");
        let (mut packs, previous) = self.previous(objects, base, &source)?;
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
        let pack = |name: &str,
                    roots: &BTreeSet<String>,
                    exclude: Option<&BTreeSet<String>>|
         -> Result<Option<GitPack>, StoreError> {
            let mut cmd = git(
                temp,
                &[
                    "pack-objects",
                    "--stdout",
                    "--non-empty",
                    "--quiet",
                    "--threads=2",
                ],
            );
            if exclude.is_some() {
                cmd.arg("--revs");
            }
            let empty = BTreeSet::new();
            let exclude = exclude.unwrap_or(&empty);
            if roots.is_subset(exclude) {
                return Ok(None);
            }
            let mut revisions = tempfile::tempfile()?;
            for id in roots.difference(exclude) {
                writeln!(revisions, "{id}")?;
            }
            for id in exclude {
                writeln!(revisions, "^{id}")?;
            }
            revisions.rewind()?;
            let data = format!("{name}.pack");
            let path = temp.join(&data);
            execute(
                cmd.env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &source)
                    .stdin(revisions)
                    .stdout(File::create_new(&path)?),
                self.cancel,
            )?;
            if fs::metadata(path)?.len() == 0 {
                return Ok(None);
            }
            let id = run(
                git(temp, &["index-pack", "--strict", "--threads=2", &data])
                    .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &source),
                self.cancel,
            )?;
            Ok(Some(GitPack {
                pack_id: oid(id.trim())?.to_owned(),
                pack: publish(&data)?,
                pack_index: publish(&format!("{name}.idx"))?,
            }))
        };
        if let Some(delta) = pack("history", &self.roots, Some(&previous))? {
            packs.push(delta);
        }
        if packs.is_empty() {
            return Err(invalid("missing Git history pack"));
        }
        let staged = pack("staged", &self.staged_objects(&source)?, None)?;
        Ok(GitSnapshot {
            head: publish("HEAD")?,
            refs: publish("packed-refs")?,
            index: publish("index")?,
            config: publish("config")?,
            packs,
            staged,
        })
    }
}
