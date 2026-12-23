//! `--changed [BASE]` for `nsh test`: selects only the test files affected by
//! changes since `BASE`, falling back conservatively to a full run whenever
//! completeness cannot be proven.
//!
//! ## Change set
//!
//! Collected from Git against `BASE`:
//! - `git diff --name-status -z BASE` (committed, staged, and unstaged edits,
//!   additions, deletions, and renames relative to `BASE`), plus
//! - `git ls-files --others --exclude-standard -z` (untracked working-tree files).
//!
//! When `BASE` is omitted, `HEAD` is checked first; if the working tree is
//! clean relative to `HEAD`, it falls back to the merge-base of the first
//! existing default branch (`origin/main`, `main`, `origin/master`, `master`).
//!
//! ## Mapping and fallback rules
//!
//! 1. Shared configuration or manifest changes (`nsh.json`, `nsh.lock`,
//!    `package.json` and lockfiles, `tsconfig*.json`, `Cargo.toml`,
//!    `Cargo.lock`, `.gitignore`, theme/locale files, `--web-host`) → full run.
//! 2. Rust source changes (`*.rs` or any file inside an app's Rust crate) →
//!    full run (including `cargo test`).
//! 3. Deleted non-test files (inside the app, or deleted code/assets) → full
//!    run, because removed edges and shadowing cannot be traced statically.
//! 4. Changed test file → select that test file.
//! 5. Changed source/asset file → select every test file that reaches it via
//!    static imports, re-exports, static `import()`, or `open(...)` (traced
//!    with `oxc` + `oxc_resolver` in `nsh_bundler::deps`).
//! 6. Test files with dynamic `import(expr)`, dynamic `open(expr)`, parse
//!    errors, or unresolved paths are marked opaque and conservatively
//!    included whenever any non-test source/asset file changes.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::bail;

/// The outcome of `--changed` filtering.
#[derive(Debug, Clone)]
pub(crate) struct Selection {
    /// Test files to run, preserving their original sorted order.
    pub(crate) files: Vec<PathBuf>,
    /// Whether the app's Rust crates (`cargo test`) should run.
    pub(crate) run_crates: bool,
    /// One-line explanation printed to stderr via `ui::note`.
    pub(crate) note: String,
}

/// Files changed in the working tree relative to a Git base revision.
#[derive(Debug, Clone, Default)]
pub(crate) struct ChangeSet {
    /// Existing modified, added, renamed-to, or untracked files.
    pub(crate) modified: Vec<PathBuf>,
    /// Deleted or renamed-from file paths.
    pub(crate) deleted: Vec<PathBuf>,
}

/// Selects the test files in `all_files` affected by changes since `base`.
pub(crate) fn select(
    app_dir: &Path,
    all_files: &[PathBuf],
    base: Option<&str>,
    page_host: Option<&Path>,
    crate_dirs: &[PathBuf],
    native_specifiers: &[String],
) -> anyhow::Result<Selection> {
    let Some(repo_root) = git_repo_root(app_dir) else {
        return Ok(full_run(all_files, "not a git repository"));
    };

    let (changes, base_label) = match collect_git_changes(&repo_root, base)? {
        GitChanges::Ready { changes, label } => (changes, label),
        GitChanges::Fallback(reason) => return Ok(full_run(all_files, &reason)),
    };

    Ok(select_from_changes(
        app_dir,
        &repo_root,
        all_files,
        &changes,
        &base_label,
        page_host,
        crate_dirs,
        native_specifiers,
    ))
}

enum GitChanges {
    Ready { changes: ChangeSet, label: String },
    Fallback(String),
}

fn git_repo_root(dir: &Path) -> Option<PathBuf> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let root = String::from_utf8(output.stdout).ok()?;
    let root = PathBuf::from(root.trim());
    Some(dunce::canonicalize(&root).unwrap_or(root))
}

fn git_verify_commit(repo_root: &Path, rev: &str) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args([
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{commit}}"),
        ])
        .output()
        .is_ok_and(|o| o.status.success())
}

fn git_merge_base(repo_root: &Path, a: &str, b: &str) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(["merge-base", a, b])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let sha = String::from_utf8(output.stdout).ok()?;
    let sha = sha.trim();
    (!sha.is_empty()).then(|| sha.to_owned())
}

fn collect_git_changes(repo_root: &Path, base: Option<&str>) -> anyhow::Result<GitChanges> {
    if let Some(rev) = base {
        if !git_verify_commit(repo_root, rev) {
            bail!("--changed: unknown git revision `{rev}`");
        }
        return match diff_and_untracked(repo_root, rev) {
            Ok(changes) => Ok(GitChanges::Ready {
                changes,
                label: rev.to_owned(),
            }),
            Err(reason) => Ok(GitChanges::Fallback(reason)),
        };
    }

    if !git_verify_commit(repo_root, "HEAD") {
        return Ok(GitChanges::Fallback(
            "repository has no commits yet".to_owned(),
        ));
    }

    let head_changes = match diff_and_untracked(repo_root, "HEAD") {
        Ok(changes) => changes,
        Err(reason) => return Ok(GitChanges::Fallback(reason)),
    };
    if !head_changes.modified.is_empty() || !head_changes.deleted.is_empty() {
        return Ok(GitChanges::Ready {
            changes: head_changes,
            label: "HEAD".to_owned(),
        });
    }

    // Working tree is clean relative to HEAD: compare the current branch
    // against the first available default branch.
    for candidate in ["origin/main", "main", "origin/master", "master"] {
        if git_verify_commit(repo_root, candidate) {
            let target = git_merge_base(repo_root, candidate, "HEAD")
                .unwrap_or_else(|| candidate.to_owned());
            return match diff_and_untracked(repo_root, &target) {
                Ok(changes) => Ok(GitChanges::Ready {
                    changes,
                    label: candidate.to_owned(),
                }),
                Err(reason) => Ok(GitChanges::Fallback(reason)),
            };
        }
    }

    Ok(GitChanges::Ready {
        changes: head_changes,
        label: "HEAD".to_owned(),
    })
}

fn diff_and_untracked(repo_root: &Path, rev: &str) -> Result<ChangeSet, String> {
    let diff = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(["diff", "--name-status", "-z", rev])
        .output()
        .map_err(|e| format!("failed to run git diff: {e}"))?;
    if !diff.status.success() {
        let stderr = String::from_utf8_lossy(&diff.stderr);
        return Err(format!("git diff failed: {}", stderr.trim()));
    }

    let mut changes = parse_name_status_z(repo_root, &diff.stdout);

    let untracked = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(["ls-files", "--others", "--exclude-standard", "-z"])
        .output()
        .map_err(|e| format!("failed to run git ls-files: {e}"))?;
    if !untracked.status.success() {
        let stderr = String::from_utf8_lossy(&untracked.stderr);
        return Err(format!("git ls-files failed: {}", stderr.trim()));
    }

    for entry in untracked
        .stdout
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
    {
        let rel = PathBuf::from(String::from_utf8_lossy(entry).into_owned());
        let joined = repo_root.join(rel);
        changes
            .modified
            .push(dunce::canonicalize(&joined).unwrap_or(joined));
    }

    Ok(changes)
}

fn parse_name_status_z(repo_root: &Path, bytes: &[u8]) -> ChangeSet {
    let mut changes = ChangeSet::default();
    let mut parts = bytes.split(|&b| b == 0).filter(|s| !s.is_empty());
    while let Some(status_bytes) = parts.next() {
        let status = String::from_utf8_lossy(status_bytes);
        let first = status.as_bytes().first().copied().unwrap_or(b'M');
        match first {
            b'R' => {
                let (Some(old), Some(new)) = (parts.next(), parts.next()) else {
                    break;
                };
                let old_path = repo_root.join(String::from_utf8_lossy(old).into_owned());
                let new_path = repo_root.join(String::from_utf8_lossy(new).into_owned());
                changes.deleted.push(old_path);
                changes
                    .modified
                    .push(dunce::canonicalize(&new_path).unwrap_or(new_path));
            }
            b'C' => {
                let (Some(_old), Some(new)) = (parts.next(), parts.next()) else {
                    break;
                };
                let new_path = repo_root.join(String::from_utf8_lossy(new).into_owned());
                changes
                    .modified
                    .push(dunce::canonicalize(&new_path).unwrap_or(new_path));
            }
            b'D' => {
                let Some(path) = parts.next() else {
                    break;
                };
                changes
                    .deleted
                    .push(repo_root.join(String::from_utf8_lossy(path).into_owned()));
            }
            _ => {
                let Some(path) = parts.next() else {
                    break;
                };
                let joined = repo_root.join(String::from_utf8_lossy(path).into_owned());
                changes
                    .modified
                    .push(dunce::canonicalize(&joined).unwrap_or(joined));
            }
        }
    }
    changes
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn select_from_changes(
    app_dir: &Path,
    repo_root: &Path,
    all_files: &[PathBuf],
    changes: &ChangeSet,
    base_label: &str,
    page_host: Option<&Path>,
    crate_dirs: &[PathBuf],
    native_specifiers: &[String],
) -> Selection {
    let total = all_files.len();
    if changes.modified.is_empty() && changes.deleted.is_empty() {
        return Selection {
            files: Vec::new(),
            run_crates: false,
            note: format!(
                "no files changed since {base_label}; skipping {total} {}",
                plural(total)
            ),
        };
    }

    let app_dir = dunce::canonicalize(app_dir).unwrap_or_else(|_| app_dir.to_path_buf());
    let repo_root = dunce::canonicalize(repo_root).unwrap_or_else(|_| repo_root.to_path_buf());
    let page_host = page_host.map(|p| dunce::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()));
    let crate_dirs: Vec<PathBuf> = crate_dirs
        .iter()
        .map(|d| dunce::canonicalize(d).unwrap_or_else(|_| d.clone()))
        .collect();
    let implicit_files: HashSet<PathBuf> = nsh_bundler::deps::app_implicit_files(&app_dir)
        .into_iter()
        .collect();

    let display_rel = |p: &Path| -> String {
        p.strip_prefix(&repo_root)
            .unwrap_or(p)
            .display()
            .to_string()
    };

    // 1. Check global / shared fallback conditions across all changed files.
    for path in changes.modified.iter().chain(changes.deleted.iter()) {
        if let Some(reason) = global_fallback_reason(
            path,
            &app_dir,
            &repo_root,
            page_host.as_deref(),
            &crate_dirs,
            &implicit_files,
        ) {
            return full_run(all_files, &format!("{reason} ({})", display_rel(path)));
        }
    }

    // 2. Deleted non-test files cannot be traced reliably: fall back.
    for path in &changes.deleted {
        if !is_test_filename(path) && (path.starts_with(&app_dir) || is_code_or_asset(path)) {
            return full_run(
                all_files,
                &format!("deleted file cannot be traced ({})", display_rel(path)),
            );
        }
    }

    // 3. Build the dependency graph for all discovered test files.
    let canonical_files: Vec<PathBuf> = all_files
        .iter()
        .map(|f| dunce::canonicalize(f).unwrap_or_else(|_| f.clone()))
        .collect();

    let graph =
        match nsh_bundler::deps::trace_test_files(&app_dir, &canonical_files, native_specifiers) {
            Ok(graph) => graph,
            Err(err) => {
                return full_run(
                    all_files,
                    &format!("could not build dependency graph: {err}"),
                );
            }
        };

    let mut test_index: HashMap<&Path, usize> = HashMap::with_capacity(canonical_files.len());
    let mut reverse_deps: HashMap<&Path, Vec<usize>> = HashMap::new();
    let mut opaque_indices: Vec<usize> = Vec::new();

    for (idx, canonical) in canonical_files.iter().enumerate() {
        test_index.insert(canonical.as_path(), idx);
        if let Some(deps) = graph.get(canonical) {
            for dep in &deps.files {
                reverse_deps.entry(dep.as_path()).or_default().push(idx);
            }
            if let Some(reason) = &deps.opaque {
                log::debug!(
                    target: "nsh::test",
                    "changed: {} is opaque ({reason})",
                    display_rel(canonical)
                );
                opaque_indices.push(idx);
            }
        } else {
            opaque_indices.push(idx);
        }
    }

    // 4. Map each modified/added file to affected test indices.
    let mut selected: BTreeSet<usize> = BTreeSet::new();
    let mut non_test_code_changed = false;

    for path in &changes.modified {
        if let Some(&idx) = test_index.get(path.as_path()) {
            selected.insert(idx);
            continue;
        }
        if let Some(dependents) = reverse_deps.get(path.as_path()) {
            selected.extend(dependents.iter().copied());
        }
        if !is_test_filename(path) && (path.starts_with(&app_dir) || is_code_or_asset(path)) {
            non_test_code_changed = true;
        }
    }

    // 5. Conservatively include opaque test files when non-test code/assets changed.
    let mut opaque_added = 0;
    if non_test_code_changed {
        for &idx in &opaque_indices {
            if selected.insert(idx) {
                opaque_added += 1;
            }
        }
    }

    let files: Vec<PathBuf> = selected.iter().map(|&i| all_files[i].clone()).collect();
    let count = files.len();
    let note = if count == 0 {
        format!("no test files affected by changes since {base_label} ({total} skipped)")
    } else if opaque_added > 0 {
        format!(
            "running {count} of {total} {} affected since {base_label} ({opaque_added} with dynamic imports/open)",
            plural(total)
        )
    } else {
        format!(
            "running {count} of {total} {} affected since {base_label}",
            plural(total)
        )
    };

    Selection {
        files,
        run_crates: false,
        note,
    }
}

fn full_run(all_files: &[PathBuf], reason: &str) -> Selection {
    let total = all_files.len();
    Selection {
        files: all_files.to_vec(),
        run_crates: true,
        note: format!("running all {total} {}: {reason}", plural(total)),
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "test file" } else { "test files" }
}

fn global_fallback_reason(
    path: &Path,
    app_dir: &Path,
    repo_root: &Path,
    page_host: Option<&Path>,
    crate_dirs: &[PathBuf],
    implicit_files: &HashSet<PathBuf>,
) -> Option<&'static str> {
    if path.extension().and_then(|e| e.to_str()) == Some("rs") {
        return Some("Rust source changed");
    }
    if crate_dirs.iter().any(|dir| path.starts_with(dir)) {
        return Some("app Rust crate changed");
    }
    if page_host.is_some_and(|host| host == path) {
        return Some("web host module changed");
    }
    if implicit_files.contains(path) || path.starts_with(app_dir.join("locales")) {
        return Some("app-wide theme or locale changed");
    }

    let name = path.file_name().and_then(|n| n.to_str())?;
    let is_cargo = matches!(
        name,
        "Cargo.toml" | "Cargo.lock" | "rust-toolchain" | "rust-toolchain.toml"
    );
    if is_cargo {
        return Some("Cargo manifest changed");
    }

    let in_app_or_ancestor = path.starts_with(app_dir)
        || path
            .parent()
            .is_some_and(|parent| app_dir.starts_with(parent) && parent.starts_with(repo_root));
    if !in_app_or_ancestor {
        return None;
    }

    if matches!(
        name,
        "nsh.json"
            | "nsh.lock"
            | "package.json"
            | "package-lock.json"
            | "pnpm-lock.yaml"
            | "pnpm-workspace.yaml"
            | "yarn.lock"
            | "bun.lock"
            | "bun.lockb"
            | ".gitignore"
    ) || name == "tsconfig.json"
        || (name.starts_with("tsconfig.") && name.ends_with(".json"))
    {
        return Some("shared config or manifest changed");
    }

    None
}

fn is_test_filename(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.ends_with(".test.tsx") || n.ends_with(".test.ts"))
}

fn is_code_or_asset(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some(
            "ts" | "tsx"
                | "js"
                | "jsx"
                | "mjs"
                | "cjs"
                | "mts"
                | "cts"
                | "json"
                | "css"
                | "svg"
                | "png"
                | "jpg"
                | "jpeg"
                | "webp"
                | "gif"
                | "ttf"
                | "otf"
                | "woff"
                | "woff2"
                | "wgsl"
                | "glsl"
                | "metal"
                | "mp3"
                | "wav"
                | "ogg"
                | "m4a"
                | "mp4"
        )
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("nsh-changed-{name}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dunce::canonicalize(&dir).unwrap()
    }

    fn write(root: &Path, rel: &str, content: &str) -> PathBuf {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        dunce::canonicalize(&path).unwrap()
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn maps_direct_test_edits_and_transitive_open_dependencies() {
        let dir = temp_dir("mapping");
        write(&dir, "nsh.json", "{}");
        let a_src = write(&dir, "src/a.ts", "export const A = 1;\n");
        let b_src = write(&dir, "src/b.ts", "export const B = 2;\n");
        write(
            &dir,
            "fixtures/a.tsx",
            "import { A } from '../src/a'; console.log(A);\n",
        );
        write(
            &dir,
            "fixtures/b.tsx",
            "import { B } from '../src/b'; console.log(B);\n",
        );
        let t_a = write(
            &dir,
            "tests/a.test.tsx",
            "import { open, test } from 'nsh/test';\ntest('a', async () => { await open('../fixtures/a.tsx'); });\n",
        );
        let t_b = write(
            &dir,
            "tests/b.test.tsx",
            "import { open, test } from 'nsh/test';\ntest('b', async () => { await open('../fixtures/b.tsx'); });\n",
        );
        let all = vec![t_a.clone(), t_b.clone()];

        // Changing src/a.ts selects only a.test.tsx.
        let sel = select_from_changes(
            &dir,
            &dir,
            &all,
            &ChangeSet {
                modified: vec![a_src],
                deleted: Vec::new(),
            },
            "HEAD",
            None,
            &[],
            &[],
        );
        assert_eq!(sel.files, vec![t_a.clone()]);
        assert!(!sel.run_crates);

        // Changing tests/b.test.tsx directly selects only b.test.tsx.
        let sel = select_from_changes(
            &dir,
            &dir,
            &all,
            &ChangeSet {
                modified: vec![t_b.clone()],
                deleted: Vec::new(),
            },
            "HEAD",
            None,
            &[],
            &[],
        );
        assert_eq!(sel.files, vec![t_b.clone()]);

        // Unrelated docs edit selects nothing.
        let readme = write(&dir, "README.md", "hi\n");
        let sel = select_from_changes(
            &dir,
            &dir,
            &all,
            &ChangeSet {
                modified: vec![readme],
                deleted: Vec::new(),
            },
            "HEAD",
            None,
            &[],
            &[],
        );
        assert!(sel.files.is_empty());

        let _ = b_src;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn falls_back_on_shared_config_rust_and_deletions() {
        let dir = temp_dir("fallbacks");
        let nsh_json = write(&dir, "nsh.json", "{}");
        let t_a = write(
            &dir,
            "tests/a.test.tsx",
            "import { test } from 'nsh/test';\n",
        );
        let t_b = write(
            &dir,
            "tests/b.test.tsx",
            "import { test } from 'nsh/test';\n",
        );
        let all = vec![t_a.clone(), t_b.clone()];

        // Shared config: nsh.json
        let sel = select_from_changes(
            &dir,
            &dir,
            &all,
            &ChangeSet {
                modified: vec![nsh_json],
                deleted: Vec::new(),
            },
            "HEAD",
            None,
            &[],
            &[],
        );
        assert_eq!(sel.files, all);
        assert!(sel.run_crates);
        assert!(sel.note.contains("shared config"), "{}", sel.note);

        // Rust source change
        let rs = write(&dir, "native/src/lib.rs", "");
        let sel = select_from_changes(
            &dir,
            &dir,
            &all,
            &ChangeSet {
                modified: vec![rs],
                deleted: Vec::new(),
            },
            "HEAD",
            None,
            &[],
            &[],
        );
        assert_eq!(sel.files, all);
        assert!(sel.run_crates);
        assert!(sel.note.contains("Rust source"), "{}", sel.note);

        // Deleted non-test file
        let sel = select_from_changes(
            &dir,
            &dir,
            &all,
            &ChangeSet {
                modified: Vec::new(),
                deleted: vec![dir.join("src/removed.ts")],
            },
            "HEAD",
            None,
            &[],
            &[],
        );
        assert_eq!(sel.files, all);
        assert!(sel.run_crates);
        assert!(sel.note.contains("deleted file"), "{}", sel.note);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dynamic_open_is_conservatively_included_without_forcing_unrelated_static_tests() {
        let dir = temp_dir("opaque");
        write(&dir, "nsh.json", "{}");
        let a_src = write(&dir, "src/a.ts", "export const A = 1;\n");
        write(
            &dir,
            "fixtures/a.tsx",
            "import { A } from '../src/a'; console.log(A);\n",
        );
        write(&dir, "fixtures/b.tsx", "export {};\n");
        let t_static_b = write(
            &dir,
            "tests/b.test.tsx",
            "import { open, test } from 'nsh/test';\ntest('b', async () => { await open('../fixtures/b.tsx'); });\n",
        );
        let t_dynamic = write(
            &dir,
            "tests/dyn.test.tsx",
            "import { open, test } from 'nsh/test';\nfunction go(p: string) { return open(p); }\ntest('d', () => go('../fixtures/a.tsx'));\n",
        );
        let all = vec![t_static_b.clone(), t_dynamic.clone()];

        let sel = select_from_changes(
            &dir,
            &dir,
            &all,
            &ChangeSet {
                modified: vec![a_src],
                deleted: Vec::new(),
            },
            "HEAD",
            None,
            &[],
            &[],
        );
        assert_eq!(sel.files, vec![t_dynamic]);
        assert!(sel.note.contains("dynamic imports/open"), "{}", sel.note);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn git_integration_handles_working_tree_untracked_deletions_and_clean_tree_fallback() {
        let dir = temp_dir("git");
        git(&dir, &["init", "-b", "main"]);
        write(&dir, "nsh.json", "{}");
        let a = write(&dir, "src/a.ts", "export const A = 1;\n");
        write(&dir, "src/b.ts", "export const B = 2;\n");
        let t_a = write(
            &dir,
            "tests/a.test.tsx",
            "import { A } from '../src/a';\nimport { test } from 'nsh/test';\ntest('a', () => { console.log(A); });\n",
        );
        let t_b = write(
            &dir,
            "tests/b.test.tsx",
            "import { B } from '../src/b';\nimport { test } from 'nsh/test';\ntest('b', () => { console.log(B); });\n",
        );
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-m", "initial"]);

        // 1. Clean tree on main -> 0 tests selected.
        let all = vec![t_a.clone(), t_b.clone()];
        let sel = select(&dir, &all, None, None, &[], &[]).unwrap();
        assert!(sel.files.is_empty(), "{:?}", sel);

        // 2. Unstaged edit to src/a.ts -> selects only a.test.tsx.
        std::fs::write(&a, "export const A = 2;\n").unwrap();
        let sel = select(&dir, &all, None, None, &[], &[]).unwrap();
        assert_eq!(sel.files, vec![t_a.clone()]);

        // 3. Commit on a feature branch -> clean working tree falls back to `main`.
        git(&dir, &["checkout", "-b", "feature"]);
        git(&dir, &["add", "src/a.ts"]);
        git(&dir, &["commit", "-m", "change a"]);
        let sel = select(&dir, &all, None, None, &[], &[]).unwrap();
        assert_eq!(sel.files, vec![t_a.clone()]);
        assert!(sel.note.contains("since main"), "{}", sel.note);

        // 4. Untracked new test file -> selected against HEAD.
        let t_new = write(
            &dir,
            "tests/new.test.tsx",
            "import { test } from 'nsh/test';\ntest('n', () => {});\n",
        );
        let all_with_new = vec![t_a.clone(), t_b.clone(), t_new.clone()];
        let sel = select(&dir, &all_with_new, None, None, &[], &[]).unwrap();
        assert_eq!(sel.files, vec![t_new]);

        // 5. Explicit BASE includes both committed branch changes and untracked file.
        let sel = select(&dir, &all_with_new, Some("main"), None, &[], &[]).unwrap();
        assert_eq!(sel.files, vec![t_a.clone(), all_with_new[2].clone()]);

        // 6. Uncommitted deletion of a source file -> falls back to full run.
        std::fs::remove_file(dir.join("src/b.ts")).unwrap();
        let sel = select(&dir, &all, None, None, &[], &[]).unwrap();
        assert_eq!(sel.files, all);
        assert!(sel.note.contains("deleted file"), "{}", sel.note);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
