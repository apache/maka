//! Persistence for `nsh test --only-failed`: records failed `(file, test)`
//! pairs in `.nsh/test/last-failed.json`, reloads them to narrow subsequent
//! runs, and updates or removes the file as failures pass.

use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
};

use anyhow::Context as _;
use nsh_testing::{TestResult, TestStatus};
use serde::{Deserialize, Serialize};

const FILE_NAME: &str = "last-failed.json";
const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct LastFailed {
    pub version: u32,
    pub failures: Vec<FailedTest>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(super) struct FailedTest {
    pub file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test: Option<String>,
}

pub(super) fn state_path(work_dir: &Path) -> PathBuf {
    work_dir.join(FILE_NAME)
}

/// Portable key for `file`: relative to `app_dir` with `/` separators when
/// inside `app_dir`, else absolute with `/` separators.
fn file_key(app_dir: &Path, file: &Path) -> String {
    let shown = file.strip_prefix(app_dir).unwrap_or(file);
    shown.to_string_lossy().replace('\\', "/")
}

/// Resolves a stored `file` key back to a canonical path on disk, if it still
/// exists.
fn resolve_key(app_dir: &Path, key: &str) -> Option<PathBuf> {
    let raw = Path::new(key);
    let candidate = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        app_dir.join(raw)
    };
    dunce::canonicalize(&candidate).ok()
}

/// Loads `.nsh/test/last-failed.json` into a map of canonical test file path
/// to failed test names (an empty `Vec` means the whole file failed to load
/// and all tests in it should be rerun). Returns `Ok(None)` when no failed
/// tests are recorded.
pub(super) fn load(
    work_dir: &Path,
    app_dir: &Path,
) -> anyhow::Result<Option<HashMap<PathBuf, Vec<String>>>> {
    let path = state_path(work_dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err).with_context(|| format!("read {}", path.display())),
    };
    let state: LastFailed =
        serde_json::from_str(&text).with_context(|| format!("parse {}", path.display()))?;
    if state.version != VERSION || state.failures.is_empty() {
        return Ok(None);
    }
    let mut by_file: HashMap<PathBuf, Option<Vec<String>>> = HashMap::new();
    for entry in state.failures {
        let Some(file) = resolve_key(app_dir, &entry.file) else {
            continue;
        };
        match entry.test {
            None => {
                // File-level failure: rerun all tests in this file.
                by_file.insert(file, None);
            }
            Some(name) => {
                let slot = by_file.entry(file).or_insert_with(|| Some(Vec::new()));
                if let Some(names) = slot
                    && !names.contains(&name)
                {
                    names.push(name);
                }
            }
        }
    }
    if by_file.is_empty() {
        return Ok(None);
    }
    Ok(Some(
        by_file
            .into_iter()
            .map(|(file, names)| (file, names.unwrap_or_default()))
            .collect(),
    ))
}

/// How much of a test file was evaluated during a run, used to decide whether
/// previously recorded failures absent from `results` were renamed or removed
/// and can be pruned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RunScope {
    /// Only a subset of tests was eligible (e.g. `--filter` or `--bail`
    /// stopped execution early): only update tests present in `results`.
    Partial,
    /// Every test in the file ran without filters or bail: previously recorded
    /// failures absent from `results` no longer exist.
    WholeFile,
    /// Only these exact test names were requested (`--only-failed`, without
    /// filters or bail) and the file ran to completion: any requested name
    /// absent from `results` no longer exists.
    Selected(Vec<String>),
}

/// Outcome of one test file run, used to update `.nsh/test/last-failed.json`.
#[derive(Debug, Clone)]
pub(super) struct RanFile {
    pub path: PathBuf,
    pub results: Vec<TestResult>,
    pub file_error: Option<String>,
    pub scope: RunScope,
}

/// Merges the results of `ran_files` into `.nsh/test/last-failed.json`,
/// removing tests that passed (or are now skipped/todo) and pruning stale
/// failures that disappeared from fully evaluated files or selections,
/// recording tests or files that failed, and deleting the file when no
/// failures remain.
pub(super) fn update(work_dir: &Path, app_dir: &Path, ran_files: &[RanFile]) -> anyhow::Result<()> {
    let path = state_path(work_dir);
    let mut set: BTreeSet<FailedTest> = match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str::<LastFailed>(&text)
            .ok()
            .filter(|state| state.version == VERSION)
            .map(|state| {
                state
                    .failures
                    .into_iter()
                    .filter(|entry| resolve_key(app_dir, &entry.file).is_some())
                    .collect()
            })
            .unwrap_or_default(),
        Err(_) => BTreeSet::new(),
    };

    for ran in ran_files {
        let key = file_key(app_dir, &ran.path);
        if ran.file_error.is_some() {
            set.retain(|entry| entry.file != key);
            set.insert(FailedTest {
                file: key,
                test: None,
            });
            continue;
        }
        set.remove(&FailedTest {
            file: key.clone(),
            test: None,
        });
        match &ran.scope {
            RunScope::Partial => {}
            RunScope::WholeFile => {
                set.retain(|entry| entry.file != key);
            }
            RunScope::Selected(names) => {
                for name in names {
                    set.remove(&FailedTest {
                        file: key.clone(),
                        test: Some(name.clone()),
                    });
                }
            }
        }
        for result in &ran.results {
            let entry = FailedTest {
                file: key.clone(),
                test: Some(result.name.clone()),
            };
            match result.status {
                TestStatus::Failed => {
                    set.insert(entry);
                }
                TestStatus::Passed | TestStatus::Skipped | TestStatus::Todo => {
                    set.remove(&entry);
                }
            }
        }
    }

    if set.is_empty() {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err).with_context(|| format!("remove {}", path.display())),
        }
        return Ok(());
    }

    std::fs::create_dir_all(work_dir).with_context(|| format!("{}", work_dir.display()))?;
    let state = LastFailed {
        version: VERSION,
        failures: set.into_iter().collect(),
    };
    let json = serde_json::to_string_pretty(&state)?;
    let tmp = work_dir.join(format!("{FILE_NAME}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, format!("{json}\n"))
        .with_context(|| format!("write {}", tmp.display()))?;
    std::fs::rename(&tmp, &path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use nsh_testing::Failure;

    use super::*;

    fn passed(name: &str) -> TestResult {
        TestResult::new(name, Duration::from_millis(5), TestStatus::Passed, None)
    }

    fn failed(name: &str) -> TestResult {
        TestResult::new(
            name,
            Duration::from_millis(5),
            TestStatus::Failed,
            Some(Failure::new("boom")),
        )
    }

    fn ran(
        path: PathBuf,
        results: Vec<TestResult>,
        file_error: Option<String>,
        scope: RunScope,
    ) -> RanFile {
        RanFile {
            path,
            results,
            file_error,
            scope,
        }
    }

    #[test]
    fn save_rerun_partial_pass_and_clear_last_failed() {
        let root = std::env::temp_dir().join(format!("nsh-last-failed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("tests")).unwrap();
        let a = root.join("tests/A.test.ts");
        let b = root.join("tests/B.test.ts");
        std::fs::write(&a, "").unwrap();
        std::fs::write(&b, "").unwrap();
        let root = dunce::canonicalize(&root).unwrap();
        let a = dunce::canonicalize(&a).unwrap();
        let b = dunce::canonicalize(&b).unwrap();
        let work_dir = root.join(".nsh/test");

        // Initially absent.
        assert_eq!(load(&work_dir, &root).unwrap(), None);

        // First run: two failures across two files.
        update(
            &work_dir,
            &root,
            &[
                ran(
                    a.clone(),
                    vec![passed("ok"), failed("cart › adds")],
                    None,
                    RunScope::WholeFile,
                ),
                ran(b.clone(), vec![failed("loads")], None, RunScope::WholeFile),
            ],
        )
        .unwrap();
        assert!(state_path(&work_dir).is_file());
        let loaded = load(&work_dir, &root).unwrap().unwrap();
        assert_eq!(loaded.get(&a), Some(&vec!["cart › adds".to_owned()]));
        assert_eq!(loaded.get(&b), Some(&vec!["loads".to_owned()]));

        // Rerun only A and it passes -> B's failure is still preserved.
        update(
            &work_dir,
            &root,
            &[ran(
                a.clone(),
                vec![passed("cart › adds")],
                None,
                RunScope::Selected(vec!["cart › adds".into()]),
            )],
        )
        .unwrap();
        let loaded = load(&work_dir, &root).unwrap().unwrap();
        assert!(!loaded.contains_key(&a));
        assert_eq!(loaded.get(&b), Some(&vec!["loads".to_owned()]));

        // Rerun B and it passes -> last-failed.json is removed.
        update(
            &work_dir,
            &root,
            &[ran(
                b.clone(),
                vec![passed("loads")],
                None,
                RunScope::Selected(vec!["loads".into()]),
            )],
        )
        .unwrap();
        assert!(!state_path(&work_dir).exists());
        assert_eq!(load(&work_dir, &root).unwrap(), None);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn file_level_load_failure_reruns_whole_file_and_clears_once_loaded() {
        let root =
            std::env::temp_dir().join(format!("nsh-last-failed-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let broken = root.join("Broken.test.ts");
        std::fs::write(&broken, "").unwrap();
        let root = dunce::canonicalize(&root).unwrap();
        let broken = dunce::canonicalize(&broken).unwrap();
        let work_dir = root.join(".nsh/test");

        update(
            &work_dir,
            &root,
            &[ran(
                broken.clone(),
                Vec::new(),
                Some("syntax error".into()),
                RunScope::Partial,
            )],
        )
        .unwrap();
        let loaded = load(&work_dir, &root).unwrap().unwrap();
        assert_eq!(loaded.get(&broken), Some(&Vec::new()));

        // Once it loads and passes, the file-level failure clears.
        update(
            &work_dir,
            &root,
            &[ran(
                broken.clone(),
                vec![passed("works")],
                None,
                RunScope::WholeFile,
            )],
        )
        .unwrap();
        assert!(!state_path(&work_dir).exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn whole_file_and_selected_scopes_prune_stale_entries_while_partial_preserves_them() {
        let root =
            std::env::temp_dir().join(format!("nsh-last-failed-scope-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let a = root.join("A.test.ts");
        std::fs::write(&a, "").unwrap();
        let root = dunce::canonicalize(&root).unwrap();
        let a = dunce::canonicalize(&a).unwrap();
        let work_dir = root.join(".nsh/test");

        // Record two failures in A.
        update(
            &work_dir,
            &root,
            &[ran(
                a.clone(),
                vec![failed("first"), failed("second")],
                None,
                RunScope::WholeFile,
            )],
        )
        .unwrap();

        // Partial run that only saw `first` pass keeps `second`.
        update(
            &work_dir,
            &root,
            &[ran(
                a.clone(),
                vec![passed("first")],
                None,
                RunScope::Partial,
            )],
        )
        .unwrap();
        assert_eq!(
            load(&work_dir, &root).unwrap().unwrap().get(&a),
            Some(&vec!["second".to_owned()])
        );

        // Selected run for `second` where `second` disappeared (0 results) prunes it.
        update(
            &work_dir,
            &root,
            &[ran(
                a.clone(),
                Vec::new(),
                None,
                RunScope::Selected(vec!["second".into()]),
            )],
        )
        .unwrap();
        assert!(!state_path(&work_dir).exists());

        // Whole-file run with renamed test replaces old failure with nothing.
        update(
            &work_dir,
            &root,
            &[ran(
                a.clone(),
                vec![failed("old")],
                None,
                RunScope::WholeFile,
            )],
        )
        .unwrap();
        update(
            &work_dir,
            &root,
            &[ran(
                a.clone(),
                vec![passed("renamed")],
                None,
                RunScope::WholeFile,
            )],
        )
        .unwrap();
        assert!(!state_path(&work_dir).exists());

        let _ = std::fs::remove_dir_all(&root);
    }
}
