//! The shared workspaces of apps whose Rust is installed nshm only, and their prebuilds.

use super::*;

/// How long a shared build nobody used stays on this machine.
pub(super) const SHARED_KEPT: std::time::Duration =
    std::time::Duration::from_secs(30 * 24 * 60 * 60);

/// The workspace of the apps whose Rust is the installed nshm `crates`
/// only: `~/.nsh/builds/<fingerprint>`, after what decides the build (this
/// nsh, the nshm in order with their features, `unify`, the Apple
/// minimums). Its binaries are built once and kept; builds no app used for
/// [`SHARED_KEPT`] are removed as a new one starts.
pub(super) fn shared_workspace(
    crates: &[AppCrate],
    unify: bool,
    minimums: &AppleMinimums,
) -> anyhow::Result<PathBuf> {
    use sha2::Digest as _;
    let builds = nsh_bundler::nshm::home()
        .context("no home directory to build nshm in: set NSH_HOME")?
        .join("builds");
    let mut hash = sha2::Sha256::new();
    hash.update(env!("CARGO_PKG_VERSION"));
    hash.update(env!("NSH_GIT_SHA_FULL"));
    for c in crates {
        hash.update(format!(
            "\0{}\0{}\0{:?}",
            c.package,
            c.dir.display(),
            c.features
        ));
    }
    hash.update(format!("\0{unify}\0{minimums:?}"));
    let id: String = hash.finalize()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let dir = builds.join(id);
    let used = dir.join(".used");
    let inputs = SharedInputs::of(crates, unify, minimums);
    if !dir.is_dir() {
        prune_shared(&builds);
        // A new build compiles nsh's crates and the nshm again (the
        // dependencies they share with an earlier build come from the
        // shared target directory): say what made it new.
        let reasons = SharedInputs::closest(&builds)
            .into_iter()
            .filter(|earlier| earlier.shares_nshm(&inputs))
            .map(|earlier| inputs.changed_since(&earlier))
            .min_by_key(Vec::len);
        match reasons {
            Some(reasons) if !reasons.is_empty() => ui::note(format!(
                "Building the app's nshm anew: {}",
                reasons.join(", ")
            )),
            Some(_) => ui::note("Building the app's nshm anew"),
            None => ui::note("Building the app's nshm: no earlier build of them on this machine"),
        }
    }
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    // What decided it, for the next new build to compare with.
    if let Ok(text) = serde_json::to_string_pretty(&inputs) {
        let _ = write(&dir.join(SharedInputs::FILE), &text);
    }
    // Its last use, for [`prune_shared`].
    fs::write(&used, "").with_context(|| format!("writing {}", used.display()))?;
    Ok(dir)
}

/// The log of the background build [`spawn_prebuild`] starts, in
/// `~/.nsh/builds`.
pub(super) const PREBUILD_LOG: &str = "prebuild.log";

/// The file a background build ([`prebuild_shared`]) holds locked in the
/// shared build while it builds.
pub(super) const PREBUILD_LOCK: &str = ".prebuild.lock";

/// The lock [`RustApp::describe`] holds while it builds and runs the
/// describing program, in the generated workspace.
pub(super) const DESCRIBE_LOCK: &str = ".describe.lock";

/// Opens `path` (created when missing) and waits until this process holds
/// it alone; released when the returned file is dropped.
pub(crate) fn lock_file(path: &Path) -> anyhow::Result<fs::File> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .with_context(|| format!("open {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => return Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => {}
        Err(std::fs::TryLockError::Error(e)) => {
            return Err(e).with_context(|| format!("lock {}", path.display()));
        }
    }
    // Held by another nsh building the same app, or by a development
    // session waiting for a fix to its code: say so, then wait.
    ui::note(format!("waiting for another nsh using {}", ui::path(path)));
    file.lock()
        .with_context(|| format!("lock {}", path.display()))?;
    Ok(file)
}

/// Starts building, in the background, what `nsh run` builds for the app
/// in `app_dir` when its Rust is installed nshm only ([`shared_workspace`]),
/// with the nsh at `exe`: `nsh add` and `nsh upgrade` call it, so the
/// first `nsh run` after them finds nsh's crates and the nshm built, or
/// waits for that build ([`wait_for_prebuild`]) instead of making another.
/// An app with crates of its own builds as it did; nothing starts from a
/// checkout's nsh, on CI or with `NSH_PREBUILD=0`.
pub(crate) fn spawn_prebuild(exe: &Path, app_dir: &Path) {
    // Only a released or nightly nsh shares builds ([`RustApp::of`]); a
    // checkout's builds the app's own workspace.
    if cfg!(test)
        || crate::runtime::cli_checkout().is_some()
        || env::var_os("CI").is_some_and(|v| !v.is_empty())
        || env::var_os("NSH_PREBUILD").is_some_and(|v| v == "0")
    {
        return;
    }
    // A prebuild is a best-effort background optimization; the command that
    // builds or runs the app reports an unreadable manifest.
    let Ok(Some(text)) = nsh_bundler::app_dir::read_optional(&app_dir.join("nsh.json")) else {
        return;
    };
    let Ok(config) = serde_json::from_str::<serde_json::Value>(&text) else {
        return;
    };
    // Its own crates (`"rust"`, a Rust app's `"root"`) build in the app's
    // workspace, and nshm only through `"dependencies"`.
    if config.get("rust").is_some()
        || config.get("root").is_some()
        || config
            .get("dependencies")
            .and_then(serde_json::Value::as_object)
            .is_none_or(|deps| {
                // A directory's nshm builds in the app's own workspace.
                deps.is_empty() || deps.values().any(|d| d.get("path").is_some())
            })
    {
        return;
    }
    let Some(builds) = nsh_bundler::nshm::home().map(|h| h.join("builds")) else {
        return;
    };
    let log = builds.join(PREBUILD_LOG);
    let Ok(out) = fs::create_dir_all(&builds).and_then(|()| fs::File::create(&log)) else {
        return;
    };
    let Ok(err) = out.try_clone() else {
        return;
    };
    let mut cmd = Command::new(exe);
    if ui::verbose() {
        cmd.arg("--verbose");
    }
    cmd.arg("prebuild")
        .arg(app_dir)
        .current_dir(app_dir)
        .stdin(std::process::Stdio::null())
        .stdout(out)
        .stderr(err);
    // Not ended with the terminal or the command that started it; on
    // Windows with a hidden console, which Cargo and rustc inherit.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(
        &mut cmd,
        windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP
            | windows_sys::Win32::System::Threading::CREATE_NO_WINDOW,
    );
    match cmd.spawn() {
        Ok(_) => ui::note(format!(
            "building the app's nshm in the background for `nsh run` (log: {})",
            ui::path(&log)
        )),
        Err(e) => ui::debug(format!("no background build of the app's nshm: {e}")),
    }
}

/// `nsh prebuild <app>` ([`spawn_prebuild`]): builds what `nsh run` on this
/// machine builds first for an app whose Rust is installed nshm only (the
/// program that describes it and the development host), holding
/// [`PREBUILD_LOCK`] in its shared build meanwhile. Any other app: nothing.
pub(crate) fn prebuild_shared(dir: &Path) -> anyhow::Result<()> {
    let target = crate::run::Target::native();
    // As `nsh run` for this machine: its host shares the describing
    // program's build (`shares_dev_build`).
    let unify = target != crate::run::Target::Web;
    // `of` takes an entry and looks for the app from its directory: the
    // app's entry as `nsh run` finds it (a Rust app's root `nsh.json`, else
    // its `"entry"` or `App.tsx`), not the directory, whose parent is not
    // the app's.
    let entry = crate::entry::resolve(dir)?;
    // The build is held from the moment its directory is known (`of`,
    // [`hold_prebuild`]), so an `nsh run` started meanwhile waits for it.
    IN_PREBUILD.store(true, std::sync::atomic::Ordering::Relaxed);
    let Some(app) = of(&entry, unify, Some(target.os()))? else {
        ui::debug("no Rust in the app: nothing to build");
        return Ok(());
    };
    if !app.shared {
        ui::debug("the app builds in its own workspace: nothing to build");
        return Ok(());
    }
    set_current(app.clone());
    let started = std::time::Instant::now();
    app.describe()?;
    crate::runtime::file(target.platform(), false)?;
    ui::done(format!(
        "built the app's nshm for `nsh run` in {}",
        ui::duration(started.elapsed())
    ));
    Ok(())
}

/// Set in `nsh prebuild` ([`prebuild_shared`]): [`of`] then holds the
/// shared build's [`PREBUILD_LOCK`] ([`hold_prebuild`]) instead of waiting
/// on it.
pub(super) static IN_PREBUILD: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Locks [`PREBUILD_LOCK`] in the shared build `workspace` for the rest of
/// this process (`nsh prebuild`), after any other background build of it.
pub(super) fn hold_prebuild(workspace: &Path) -> anyhow::Result<()> {
    static HELD: std::sync::Mutex<Option<fs::File>> = std::sync::Mutex::new(None);
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(workspace.join(PREBUILD_LOCK))?;
    file.lock()?;
    *HELD.lock().unwrap_or_else(|e| e.into_inner()) = Some(file);
    Ok(())
}

/// Waits for the background build of the shared build `workspace`
/// ([`prebuild_shared`]), if one is running, saying so: the command then
/// finds what it built instead of building it beside it.
pub(super) fn wait_for_prebuild(workspace: &Path) -> anyhow::Result<()> {
    let Ok(file) = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(workspace.join(PREBUILD_LOCK))
    else {
        return Ok(());
    };
    match file.try_lock() {
        Ok(()) => Ok(()),
        Err(std::fs::TryLockError::WouldBlock) => {
            let log = workspace
                .parent()
                .map(|builds| builds.join(PREBUILD_LOG))
                .unwrap_or_default();
            // A line, not a spinner: also in logs and with `--verbose`.
            ui::note(format!(
                "waiting for the background build of the app's nshm (log: {})",
                ui::path(&log)
            ));
            let started = std::time::Instant::now();
            file.lock()
                .context("waiting for the background build of the app's nshm")?;
            ui::done(format!(
                "waited {} for the background build",
                ui::duration(started.elapsed())
            ));
            Ok(())
        }
        Err(std::fs::TryLockError::Error(_)) => Ok(()),
    }
}

/// What decides a shared build ([`shared_workspace`]), in words: kept in
/// it as [`SharedInputs::FILE`], so a new build can say which of them
/// changed since an earlier one (an nsh upgrade, an nshm's version or
/// features, the Apple minimums).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct SharedInputs {
    /// This nsh: its version and revision.
    pub(super) nsh: String,
    /// The nshm in order: package, installed version, features.
    pub(super) nshm: Vec<(String, String, Vec<String>)>,
    pub(super) unify: bool,
    pub(super) minimums: String,
}

impl SharedInputs {
    const FILE: &str = "inputs.json";

    pub(super) fn of(crates: &[AppCrate], unify: bool, minimums: &AppleMinimums) -> Self {
        let sha = env!("NSH_GIT_SHA_FULL");
        SharedInputs {
            nsh: format!("{VERSION} ({})", &sha[..sha.len().min(9)]),
            nshm: crates
                .iter()
                .map(|c| {
                    // `~/.nsh/nshms/<name>/<version>`, a Git one's
                    // directory its revision.
                    let version = c
                        .dir
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    (c.package.clone(), version, c.features.clone())
                })
                .collect(),
            unify,
            minimums: minimums.to_string(),
        }
    }

    /// The inputs the builds in `builds` recorded, most recently used
    /// first (builds from before the record have none).
    pub(super) fn closest(builds: &Path) -> Vec<SharedInputs> {
        let Ok(entries) = fs::read_dir(builds) else {
            return Vec::new();
        };
        let mut found: Vec<(std::time::SystemTime, SharedInputs)> = entries
            .flatten()
            .filter_map(|entry| {
                let text = fs::read_to_string(entry.path().join(Self::FILE)).ok()?;
                let inputs = serde_json::from_str(&text).ok()?;
                let used = fs::metadata(entry.path().join(".used"))
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::UNIX_EPOCH);
                Some((used, inputs))
            })
            .collect();
        found.sort_by_key(|(used, _)| std::cmp::Reverse(*used));
        found.into_iter().map(|(_, inputs)| inputs).collect()
    }

    /// Whether it builds one of the nshm `other` builds: an earlier build
    /// of the same app, rather than of another.
    pub(super) fn shares_nshm(&self, other: &SharedInputs) -> bool {
        self.nshm
            .iter()
            .any(|(p, ..)| other.nshm.iter().any(|(q, ..)| p == q))
    }

    /// What differs from `earlier`, in words: `nsh 0.8.0 (…) → 0.8.1 (…)`,
    /// `nsh-omarchy 0.3.0 → 0.4.0`, `nsmetry added`, ….
    pub(super) fn changed_since(&self, earlier: &SharedInputs) -> Vec<String> {
        let mut changes = Vec::new();
        if self.nsh != earlier.nsh {
            changes.push(format!("nsh {} → {}", earlier.nsh, self.nsh));
        }
        for (package, version, features) in &self.nshm {
            match earlier.nshm.iter().find(|(p, ..)| p == package) {
                None => changes.push(format!("{package} added")),
                Some((_, was, had)) => {
                    if was != version {
                        changes.push(format!("{package} {was} → {version}"));
                    }
                    if had != features {
                        changes.push(format!(
                            "{package} features [{}] → [{}]",
                            had.join(", "),
                            features.join(", ")
                        ));
                    }
                }
            }
        }
        for (package, ..) in &earlier.nshm {
            if !self.nshm.iter().any(|(p, ..)| p == package) {
                changes.push(format!("{package} removed"));
            }
        }
        if self.minimums != earlier.minimums {
            changes.push(format!(
                "Apple minimums {} → {}",
                earlier.minimums, self.minimums
            ));
        }
        if self.unify != earlier.unify {
            changes.push(if self.unify {
                "built with this machine's hosts".to_owned()
            } else {
                "built without this machine's hosts".to_owned()
            });
        }
        changes
    }
}

/// Removes the shared builds in `builds` no app used for [`SHARED_KEPT`].
pub(super) fn prune_shared(builds: &Path) {
    let Ok(entries) = fs::read_dir(builds) else {
        return;
    };
    for entry in entries.flatten() {
        let unused = fs::metadata(entry.path().join(".used"))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > SHARED_KEPT);
        if unused {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}
