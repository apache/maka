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

//! Unix CLI `PATH` registration shared by desktop startup and installers.
//!
//! Keeps `~/.local/bin/maka` pointing at the active self-contained Maka
//! installation and, when `~/.local/bin` is absent from the user's shell
//! `PATH`, appends a single idempotent entry to their shell profile.

use std::{
    ffi::{CStr, OsStr},
    fs::{self, OpenOptions},
    io::{self, Write as _},
    os::unix::{ffi::OsStrExt as _, fs::symlink},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use crate::{BuildInfo, Channel, app_bundle};

const MARKER_COMMENT: &str = "# Added by Maka";
const POSIX_PATH_SNIPPET: &str = r#"case ":$PATH:" in *":$HOME/.local/bin:"*) ;; *) export PATH="$PATH:$HOME/.local/bin" ;; esac"#;
const FISH_PATH_SNIPPET: &str = r#"fish_add_path --append --path "$HOME/.local/bin""#;
const SKIP_ENV: &str = "MAKA_SKIP_CLI_PATH";

static LINK_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Macos,
    Linux,
}

impl Platform {
    const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Macos
        } else {
            Self::Linux
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegistrationMode {
    /// Silent self-healing on desktop launch: respects an earlier shell rc
    /// attempt so manual user edits to dotfiles are never overwritten.
    Automatic,
    /// Explicit installer run: configures the shell rc unless already present
    /// in `PATH` or in the rc file itself.
    Explicit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymlinkOutcome {
    Created,
    Updated,
    Unchanged,
    Conflict,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellPathOutcome {
    AlreadyOnPath,
    Configured,
    AlreadyConfigured,
    AlreadyAttempted,
    Unwritable,
    UnsupportedShell,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegistrationReport {
    pub symlink: SymlinkOutcome,
    pub shell_path: ShellPathOutcome,
    pub bin_dir: PathBuf,
    pub rc_file: Option<PathBuf>,
}

pub struct RegistrationEnv<'a> {
    pub home: &'a Path,
    pub path_env: Option<&'a OsStr>,
    pub shell: Option<&'a Path>,
    pub zdotdir: Option<&'a Path>,
    pub xdg_config_home: Option<&'a Path>,
    pub mode: RegistrationMode,
    pub platform: Platform,
}

/// Silently syncs `~/.local/bin/maka` and shell `PATH` for a persistent,
/// self-contained desktop installation. Returns `None` for dev builds, npm
/// layouts, temporary locations, or mounted DMG volumes.
pub fn ensure_for_executable(exe: &Path, path_env: Option<&OsStr>) -> Option<RegistrationReport> {
    if std::env::var_os(SKIP_ENV).as_deref() == Some(OsStr::new("1")) {
        return None;
    }
    let canonical = exe.canonicalize().ok()?;
    let temp_dir = std::env::temp_dir()
        .canonicalize()
        .unwrap_or_else(|_| std::env::temp_dir());
    let excluded_temps = [
        temp_dir.as_path(),
        Path::new("/tmp"),
        Path::new("/private/tmp"),
    ];
    let maka_bin = resolve_automatic_maka_binary(
        &canonical,
        BuildInfo::current().channel,
        &excluded_temps,
        Platform::current(),
    )?;
    let home = current_home()?;
    let shell = current_shell();
    let zdotdir = abs_env_path("ZDOTDIR");
    let xdg_config_home = abs_env_path("XDG_CONFIG_HOME");
    let env = RegistrationEnv {
        home: &home,
        path_env,
        shell: shell.as_deref(),
        zdotdir: zdotdir.as_deref(),
        xdg_config_home: xdg_config_home.as_deref(),
        mode: RegistrationMode::Automatic,
        platform: Platform::current(),
    };
    match register(&maka_bin, &env) {
        Ok(report) => Some(report),
        Err(error) => {
            eprintln!("maka-desktop-shell: cli PATH registration: {error}");
            None
        }
    }
}

/// Registers `maka_bin` explicitly from an installer invocation.
pub fn register_for_installer(
    maka_bin: &Path,
    path_env: Option<&OsStr>,
) -> Result<RegistrationReport, String> {
    let canonical = maka_bin
        .canonicalize()
        .map_err(|error| format!("resolving {}: {error}", maka_bin.display()))?;
    if !canonical.is_file() {
        return Err(format!("{} is not a file", canonical.display()));
    }
    let home = current_home().ok_or_else(|| "HOME directory is not set".to_owned())?;
    let shell = current_shell();
    let zdotdir = abs_env_path("ZDOTDIR");
    let xdg_config_home = abs_env_path("XDG_CONFIG_HOME");
    let env = RegistrationEnv {
        home: &home,
        path_env,
        shell: shell.as_deref(),
        zdotdir: zdotdir.as_deref(),
        xdg_config_home: xdg_config_home.as_deref(),
        mode: RegistrationMode::Explicit,
        platform: Platform::current(),
    };
    register(&canonical, &env).map_err(|error| error.to_string())
}

/// Formats concise, user-facing output for installer invocations.
pub fn format_installer_summary(report: &RegistrationReport) -> (Option<String>, Option<String>) {
    let link_path = report.bin_dir.join("maka");
    let mut out = Vec::new();
    let mut err = None;

    match report.symlink {
        SymlinkOutcome::Created | SymlinkOutcome::Updated | SymlinkOutcome::Unchanged => {
            out.push(format!("CLI symlink: {}", link_path.display()));
        }
        SymlinkOutcome::Conflict => {
            err = Some(format!(
                "Note: {} already exists and is not managed by Maka; leaving it unchanged.",
                link_path.display()
            ));
        }
    }

    match report.shell_path {
        ShellPathOutcome::AlreadyOnPath | ShellPathOutcome::AlreadyAttempted => {}
        ShellPathOutcome::Configured => {
            if let Some(rc) = &report.rc_file {
                out.push(format!(
                    "Added {} to {}",
                    report.bin_dir.display(),
                    rc.display()
                ));
                if is_fish_rc(rc) {
                    out.push("Open a new terminal to use 'maka'.".to_owned());
                } else {
                    out.push(format!(
                        "Open a new terminal (or run: source {}) to use 'maka'.",
                        rc.display()
                    ));
                }
            }
        }
        ShellPathOutcome::AlreadyConfigured => {
            if let Some(rc) = &report.rc_file {
                if is_fish_rc(rc) {
                    out.push("Open a new terminal to use 'maka'.".to_owned());
                } else {
                    out.push(format!(
                        "Open a new terminal (or run: source {}) to use 'maka'.",
                        rc.display()
                    ));
                }
            }
        }
        ShellPathOutcome::Unwritable | ShellPathOutcome::UnsupportedShell => {
            out.push(format!(
                "Add {} to your PATH to run 'maka' from any shell.",
                report.bin_dir.display()
            ));
        }
    }

    let stdout = (!out.is_empty()).then(|| out.join("\n"));
    (stdout, err)
}

/// Core registration entrypoint with injected environment for deterministic testing.
pub fn register(maka_bin: &Path, env: &RegistrationEnv<'_>) -> io::Result<RegistrationReport> {
    let bin_dir = env.home.join(".local/bin");
    let symlink_outcome = sync_symlink(maka_bin, env.home, &bin_dir)?;
    let (shell_path, rc_file) = if symlink_outcome == SymlinkOutcome::Conflict {
        (ShellPathOutcome::AlreadyOnPath, None)
    } else {
        ensure_shell_path(env, &bin_dir)
    };
    Ok(RegistrationReport {
        symlink: symlink_outcome,
        shell_path,
        bin_dir,
        rc_file,
    })
}

/// Resolves the sibling `maka` binary when `exe` lives in a persistent,
/// self-contained packaged installation suitable for automatic PATH registration.
pub fn resolve_automatic_maka_binary(
    exe: &Path,
    channel: Channel,
    excluded_temp_dirs: &[&Path],
    platform: Platform,
) -> Option<PathBuf> {
    if channel == Channel::Dev
        || !exe.is_absolute()
        || is_non_persistent_path(exe, excluded_temp_dirs, platform)
    {
        return None;
    }
    let parent = exe.parent()?;
    match platform {
        Platform::Macos => {
            let bundle = app_bundle(exe)?;
            if bundle.starts_with("/Volumes") {
                return None;
            }
            let maka = parent.join("maka");
            maka.is_file().then_some(maka)
        }
        Platform::Linux => {
            let maka = parent.join("maka");
            let shell = parent.join("maka-desktop-shell");
            (maka.is_file() && shell.is_file()).then_some(maka)
        }
    }
}

fn is_non_persistent_path(path: &Path, excluded_temp_dirs: &[&Path], platform: Platform) -> bool {
    if excluded_temp_dirs.iter().any(|dir| path.starts_with(dir))
        || (platform == Platform::Macos && path.starts_with("/Volumes"))
    {
        return true;
    }
    path.components().any(|component| {
        matches!(
            component,
            Component::Normal(name) if name == "node_modules" || name == "AppTranslocation"
        )
    })
}

fn sync_symlink(maka_bin: &Path, home: &Path, bin_dir: &Path) -> io::Result<SymlinkOutcome> {
    let link = bin_dir.join("maka");
    match fs::symlink_metadata(&link) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(bin_dir)?;
            match symlink(maka_bin, &link) {
                Ok(()) => Ok(SymlinkOutcome::Created),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    reconcile_existing_link(&link, maka_bin, home, bin_dir)
                }
                Err(error) => Err(error),
            }
        }
        Ok(_) => reconcile_existing_link(&link, maka_bin, home, bin_dir),
        Err(error) => Err(error),
    }
}

fn reconcile_existing_link(
    link: &Path,
    maka_bin: &Path,
    home: &Path,
    bin_dir: &Path,
) -> io::Result<SymlinkOutcome> {
    let metadata = fs::symlink_metadata(link)?;
    if !metadata.file_type().is_symlink() {
        return Ok(SymlinkOutcome::Conflict);
    }
    let existing = fs::read_link(link)?;
    if existing == maka_bin {
        return Ok(SymlinkOutcome::Unchanged);
    }
    if !is_maka_managed_target(&existing, home) {
        return Ok(SymlinkOutcome::Conflict);
    }
    atomic_replace_symlink(maka_bin, link, bin_dir)?;
    Ok(SymlinkOutcome::Updated)
}

fn atomic_replace_symlink(target: &Path, link: &Path, bin_dir: &Path) -> io::Result<()> {
    let seq = LINK_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = bin_dir.join(format!(".maka.tmp.{}.{seq}", std::process::id()));
    let _ = fs::remove_file(&tmp);
    symlink(target, &tmp)?;
    if let Err(error) = fs::rename(&tmp, link) {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    Ok(())
}

fn is_maka_managed_target(target: &Path, home: &Path) -> bool {
    if target.file_name() != Some(OsStr::new("maka")) {
        return false;
    }
    if app_bundle(target).is_some() {
        return true;
    }
    if target.starts_with(home.join(".local/share/maka")) {
        return true;
    }
    if let Some(parent) = target.parent() {
        if parent.join("maka-desktop-shell").is_file() {
            return true;
        }
        // Dangling link that pointed to a custom `.../maka/maka` installation directory.
        if !target.exists() && parent.file_name() == Some(OsStr::new("maka")) {
            return true;
        }
    }
    false
}

fn ensure_shell_path(
    env: &RegistrationEnv<'_>,
    bin_dir: &Path,
) -> (ShellPathOutcome, Option<PathBuf>) {
    if env
        .path_env
        .is_some_and(|path| path_contains_dir(path, bin_dir, env.home))
    {
        return (ShellPathOutcome::AlreadyOnPath, None);
    }

    let Some((rc_file, snippet)) = select_shell_rc(env) else {
        return (ShellPathOutcome::UnsupportedShell, None);
    };

    let marker = env.home.join(".maka/cli-path-configured");
    if env.mode == RegistrationMode::Automatic && marker_contains_rc(&marker, &rc_file) {
        return (ShellPathOutcome::AlreadyAttempted, Some(rc_file));
    }

    if rc_file.exists() {
        let Ok(existing) = fs::read_to_string(&rc_file) else {
            return (ShellPathOutcome::Unwritable, Some(rc_file));
        };
        if existing.lines().any(|line| line.trim() == snippet) {
            record_marker(&marker, &rc_file);
            return (ShellPathOutcome::AlreadyConfigured, Some(rc_file));
        }
    }

    match append_rc_snippet(&rc_file, snippet) {
        Ok(()) => {
            record_marker(&marker, &rc_file);
            (ShellPathOutcome::Configured, Some(rc_file))
        }
        Err(_) => (ShellPathOutcome::Unwritable, Some(rc_file)),
    }
}

fn select_shell_rc(env: &RegistrationEnv<'_>) -> Option<(PathBuf, &'static str)> {
    let default_shell = match env.platform {
        Platform::Macos => "zsh",
        Platform::Linux => "sh",
    };
    let shell_name = env
        .shell
        .and_then(Path::file_name)
        .and_then(OsStr::to_str)
        .unwrap_or(default_shell);
    let zdotdir = env
        .zdotdir
        .filter(|path| path.is_absolute())
        .unwrap_or(env.home);
    let xdg_config = env
        .xdg_config_home
        .filter(|path| path.is_absolute())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| env.home.join(".config"));

    match shell_name {
        "zsh" => {
            let file = match env.platform {
                Platform::Macos => zdotdir.join(".zprofile"),
                Platform::Linux => zdotdir.join(".zshrc"),
            };
            Some((file, POSIX_PATH_SNIPPET))
        }
        "bash" => {
            let file = match env.platform {
                Platform::Macos => [".bash_profile", ".bash_login", ".profile"]
                    .into_iter()
                    .map(|name| env.home.join(name))
                    .find(|candidate| candidate.exists())
                    .unwrap_or_else(|| env.home.join(".bash_profile")),
                Platform::Linux => env.home.join(".bashrc"),
            };
            Some((file, POSIX_PATH_SNIPPET))
        }
        "fish" => Some((xdg_config.join("fish/conf.d/maka.fish"), FISH_PATH_SNIPPET)),
        "sh" | "dash" | "ksh" | "ash" => Some((env.home.join(".profile"), POSIX_PATH_SNIPPET)),
        _ => None,
    }
}

fn marker_contains_rc(marker: &Path, rc_file: &Path) -> bool {
    let target = rc_file.to_string_lossy();
    fs::read_to_string(marker)
        .map(|content| content.lines().any(|line| line == target))
        .unwrap_or(false)
}

fn append_rc_snippet(rc_file: &Path, snippet: &str) -> io::Result<()> {
    if let Some(parent) = rc_file.parent() {
        fs::create_dir_all(parent)?;
    }
    let existing = match fs::read_to_string(rc_file) {
        Ok(content) => Some(content),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let mut file = OpenOptions::new().create(true).append(true).open(rc_file)?;
    if let Some(content) = existing
        && !content.is_empty()
    {
        if !content.ends_with('\n') {
            file.write_all(b"\n")?;
        }
        file.write_all(b"\n")?;
    }
    writeln!(file, "{MARKER_COMMENT}")?;
    writeln!(file, "{snippet}")?;
    Ok(())
}

fn record_marker(marker: &Path, rc_file: &Path) {
    if marker_contains_rc(marker, rc_file) {
        return;
    }
    if let Some(parent) = marker.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(marker) {
        let _ = writeln!(file, "{}", rc_file.display());
    }
}

fn path_contains_dir(path_env: &OsStr, target: &Path, home: &Path) -> bool {
    let target_norm = normalize_path(target);
    std::env::split_paths(path_env).any(|entry| {
        let expanded = expand_home_prefix(&entry, home);
        normalize_path(&expanded) == target_norm
    })
}

fn expand_home_prefix(entry: &Path, home: &Path) -> PathBuf {
    let Some(text) = entry.to_str() else {
        return entry.to_path_buf();
    };
    if text == "~" || text == "$HOME" || text == "${HOME}" {
        return home.to_path_buf();
    }
    for prefix in ["~/", "$HOME/", "${HOME}/"] {
        if let Some(rest) = text.strip_prefix(prefix) {
            return home.join(rest);
        }
    }
    entry.to_path_buf()
}

fn normalize_path(path: &Path) -> PathBuf {
    path.components().collect()
}

fn is_fish_rc(rc: &Path) -> bool {
    rc.extension() == Some(OsStr::new("fish"))
}

fn current_home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

fn abs_env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

fn current_shell() -> Option<PathBuf> {
    if let Some(raw) = std::env::var_os("SHELL") {
        let trimmed = Path::new(OsStr::from_bytes(raw.as_bytes().trim_ascii()));
        if trimmed.is_absolute() {
            return Some(trimmed.to_path_buf());
        }
    }
    account_shell()
}

fn account_shell() -> Option<PathBuf> {
    let mut buffer = vec![0u8; 65_536];
    let mut entry = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut result = std::ptr::null_mut();
    // SAFETY: out pointers and scratch buffer outlive the call; pw_shell is copied before return.
    unsafe {
        if libc::getpwuid_r(
            libc::geteuid(),
            entry.as_mut_ptr(),
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut result,
        ) != 0
            || result.is_null()
        {
            return None;
        }
        let entry = entry.assume_init();
        if entry.pw_shell.is_null() {
            return None;
        }
        let bytes = CStr::from_ptr(entry.pw_shell).to_bytes().trim_ascii();
        (!bytes.is_empty()).then(|| PathBuf::from(OsStr::from_bytes(bytes)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    fn make_self_contained_macos_app(root: &Path) -> (PathBuf, PathBuf) {
        let macos = root.join("Maka.app/Contents/MacOS");
        fs::create_dir_all(&macos).unwrap();
        let shell = macos.join("maka-desktop-shell");
        let maka = macos.join("maka");
        fs::write(&shell, b"shell").unwrap();
        fs::write(&maka, b"maka").unwrap();
        (shell, maka)
    }

    fn make_self_contained_linux_dir(dir: &Path) -> (PathBuf, PathBuf) {
        fs::create_dir_all(dir).unwrap();
        let shell = dir.join("maka-desktop-shell");
        let maka = dir.join("maka");
        fs::write(&shell, b"shell").unwrap();
        fs::write(&maka, b"maka").unwrap();
        (shell, maka)
    }

    #[test]
    fn creates_symlink_and_configures_shell_rc_once_when_missing_from_path() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let (_, maka) = make_self_contained_macos_app(&temp.path().join("Applications"));

        let env = RegistrationEnv {
            home: &home,
            path_env: Some(OsStr::new("/usr/bin:/bin")),
            shell: Some(Path::new("/bin/zsh")),
            zdotdir: None,
            xdg_config_home: None,
            mode: RegistrationMode::Automatic,
            platform: Platform::Macos,
        };

        let first = register(&maka, &env).unwrap();
        assert_eq!(first.symlink, SymlinkOutcome::Created);
        assert_eq!(first.shell_path, ShellPathOutcome::Configured);
        assert_eq!(
            first.rc_file.as_deref(),
            Some(home.join(".zprofile").as_path())
        );
        assert_eq!(fs::read_link(home.join(".local/bin/maka")).unwrap(), maka);

        let rc = fs::read_to_string(home.join(".zprofile")).unwrap();
        assert!(rc.contains(MARKER_COMMENT));
        assert!(rc.contains("$HOME/.local/bin"));

        // If the user later comments out or removes the PATH line (even leaving
        // the marker comment behind), automatic launches respect that edit.
        let edited_rc = format!("# my own config\n{MARKER_COMMENT}\n# {POSIX_PATH_SNIPPET}\n");
        fs::write(home.join(".zprofile"), &edited_rc).unwrap();
        let second = register(&maka, &env).unwrap();
        assert_eq!(second.symlink, SymlinkOutcome::Unchanged);
        assert_eq!(second.shell_path, ShellPathOutcome::AlreadyAttempted);
        assert_eq!(
            fs::read_to_string(home.join(".zprofile")).unwrap(),
            edited_rc
        );

        // Switching shells still configures the new shell's rc even though zsh
        // was already recorded in the marker.
        let switched_to_fish = RegistrationEnv {
            shell: Some(Path::new("/opt/homebrew/bin/fish")),
            ..env
        };
        let fish_report = register(&maka, &switched_to_fish).unwrap();
        assert_eq!(fish_report.shell_path, ShellPathOutcome::Configured);
        assert!(home.join(".config/fish/conf.d/maka.fish").exists());

        // Switching back to zsh still respects the user's deletion.
        let back_to_zsh = register(&maka, &env).unwrap();
        assert_eq!(back_to_zsh.shell_path, ShellPathOutcome::AlreadyAttempted);

        // An explicit installer run re-applies the PATH entry when requested.
        let explicit = RegistrationEnv {
            mode: RegistrationMode::Explicit,
            ..env
        };
        let third = register(&maka, &explicit).unwrap();
        assert_eq!(third.symlink, SymlinkOutcome::Unchanged);
        assert_eq!(third.shell_path, ShellPathOutcome::Configured);
        let rc_after = fs::read_to_string(home.join(".zprofile")).unwrap();
        assert!(rc_after.starts_with(&edited_rc));
        assert!(rc_after.lines().any(|line| line == POSIX_PATH_SNIPPET));
    }

    #[test]
    fn leaves_dotfiles_untouched_when_local_bin_is_already_on_path() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let (_, maka) = make_self_contained_macos_app(&temp.path().join("Applications"));
        let path_with_local_bin = format!("/usr/bin:{}/", home.join(".local/bin").display());

        let env = RegistrationEnv {
            home: &home,
            path_env: Some(OsStr::new(&path_with_local_bin)),
            shell: Some(Path::new("/bin/zsh")),
            zdotdir: None,
            xdg_config_home: None,
            mode: RegistrationMode::Automatic,
            platform: Platform::Macos,
        };

        let report = register(&maka, &env).unwrap();
        assert_eq!(report.symlink, SymlinkOutcome::Created);
        assert_eq!(report.shell_path, ShellPathOutcome::AlreadyOnPath);
        assert!(!home.join(".zprofile").exists());
        assert!(!home.join(".zshrc").exists());
    }

    #[test]
    fn updates_stale_maka_symlink_but_never_overwrites_non_maka_entries() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let bin_dir = home.join(".local/bin");
        fs::create_dir_all(&bin_dir).unwrap();

        let (_, new_maka) = make_self_contained_macos_app(&temp.path().join("Applications"));
        let old_maka = temp.path().join("Downloads/Maka.app/Contents/MacOS/maka");
        symlink(&old_maka, bin_dir.join("maka")).unwrap();

        let env = RegistrationEnv {
            home: &home,
            path_env: Some(OsStr::new(&bin_dir)),
            shell: Some(Path::new("/bin/zsh")),
            zdotdir: None,
            xdg_config_home: None,
            mode: RegistrationMode::Automatic,
            platform: Platform::Macos,
        };

        let updated = register(&new_maka, &env).unwrap();
        assert_eq!(updated.symlink, SymlinkOutcome::Updated);
        assert_eq!(fs::read_link(bin_dir.join("maka")).unwrap(), new_maka);

        // Non-Maka symlink is preserved untouched.
        let third_party = temp.path().join("opt/other/maka");
        fs::remove_file(bin_dir.join("maka")).unwrap();
        symlink(&third_party, bin_dir.join("maka")).unwrap();
        let conflict_link = register(&new_maka, &env).unwrap();
        assert_eq!(conflict_link.symlink, SymlinkOutcome::Conflict);
        assert_eq!(fs::read_link(bin_dir.join("maka")).unwrap(), third_party);

        // Regular file is preserved untouched.
        fs::remove_file(bin_dir.join("maka")).unwrap();
        fs::write(bin_dir.join("maka"), b"user-script").unwrap();
        let conflict_file = register(&new_maka, &env).unwrap();
        assert_eq!(conflict_file.symlink, SymlinkOutcome::Conflict);
        assert_eq!(fs::read(bin_dir.join("maka")).unwrap(), b"user-script");
    }

    #[test]
    fn configures_linux_zsh_bash_and_fish_profiles_cleanly() {
        let temp = tempfile::tempdir().unwrap();
        let (_, maka) = make_self_contained_linux_dir(&temp.path().join("install"));

        // Linux zsh -> ~/.zshrc (respecting ZDOTDIR)
        let zsh_home = temp.path().join("zsh-home");
        let zdotdir = temp.path().join("zdot");
        fs::create_dir_all(&zsh_home).unwrap();
        let zsh_report = register(
            &maka,
            &RegistrationEnv {
                home: &zsh_home,
                path_env: Some(OsStr::new("/usr/bin")),
                shell: Some(Path::new("/usr/bin/zsh")),
                zdotdir: Some(&zdotdir),
                xdg_config_home: None,
                mode: RegistrationMode::Explicit,
                platform: Platform::Linux,
            },
        )
        .unwrap();
        assert_eq!(zsh_report.shell_path, ShellPathOutcome::Configured);
        assert_eq!(
            zsh_report.rc_file.as_deref(),
            Some(zdotdir.join(".zshrc").as_path())
        );

        // Linux bash -> ~/.bashrc, even if another line merely mentions .local/bin
        let bash_home = temp.path().join("bash-home");
        fs::create_dir_all(&bash_home).unwrap();
        fs::write(
            bash_home.join(".bashrc"),
            r#"alias uv="$HOME/.local/bin/uv""#.to_owned() + "\n",
        )
        .unwrap();
        let bash_report = register(
            &maka,
            &RegistrationEnv {
                home: &bash_home,
                path_env: Some(OsStr::new("/usr/bin")),
                shell: Some(Path::new("/bin/bash")),
                zdotdir: None,
                xdg_config_home: None,
                mode: RegistrationMode::Explicit,
                platform: Platform::Linux,
            },
        )
        .unwrap();
        assert_eq!(bash_report.shell_path, ShellPathOutcome::Configured);
        assert_eq!(
            bash_report.rc_file.as_deref(),
            Some(bash_home.join(".bashrc").as_path())
        );

        // macOS bash follows .bash_profile -> .bash_login -> .profile precedence
        // so an existing .bash_login is never shadowed by a newly created .bash_profile.
        let mac_bash_home = temp.path().join("mac-bash-home");
        fs::create_dir_all(&mac_bash_home).unwrap();
        fs::write(mac_bash_home.join(".bash_login"), "# existing login\n").unwrap();
        let mac_bash_report = register(
            &maka,
            &RegistrationEnv {
                home: &mac_bash_home,
                path_env: Some(OsStr::new("/usr/bin")),
                shell: Some(Path::new("/bin/bash")),
                zdotdir: None,
                xdg_config_home: None,
                mode: RegistrationMode::Explicit,
                platform: Platform::Macos,
            },
        )
        .unwrap();
        assert_eq!(mac_bash_report.shell_path, ShellPathOutcome::Configured);
        assert_eq!(
            mac_bash_report.rc_file.as_deref(),
            Some(mac_bash_home.join(".bash_login").as_path())
        );
        assert!(!mac_bash_home.join(".bash_profile").exists());

        // fish -> XDG_CONFIG_HOME/fish/conf.d/maka.fish
        let fish_home = temp.path().join("fish-home");
        let xdg_cfg = temp.path().join("xdg-cfg");
        fs::create_dir_all(&fish_home).unwrap();
        let fish_report = register(
            &maka,
            &RegistrationEnv {
                home: &fish_home,
                path_env: Some(OsStr::new("/usr/bin")),
                shell: Some(Path::new("/opt/homebrew/bin/fish")),
                zdotdir: None,
                xdg_config_home: Some(&xdg_cfg),
                mode: RegistrationMode::Explicit,
                platform: Platform::Macos,
            },
        )
        .unwrap();
        assert_eq!(fish_report.shell_path, ShellPathOutcome::Configured);
        let fish_rc = xdg_cfg.join("fish/conf.d/maka.fish");
        assert_eq!(fish_report.rc_file.as_deref(), Some(fish_rc.as_path()));
        let fish_content = fs::read_to_string(&fish_rc).unwrap();
        assert!(fish_content.contains("fish_add_path --append --path"));
    }

    #[test]
    fn skips_read_only_rc_files_without_failing() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let rc = home.join(".zprofile");
        fs::write(&rc, "# managed by nix\n").unwrap();
        let mut perms = fs::metadata(&rc).unwrap().permissions();
        perms.set_mode(0o444);
        fs::set_permissions(&rc, perms).unwrap();

        let (_, maka) = make_self_contained_macos_app(&temp.path().join("Applications"));
        let report = register(
            &maka,
            &RegistrationEnv {
                home: &home,
                path_env: Some(OsStr::new("/usr/bin")),
                shell: Some(Path::new("/bin/zsh")),
                zdotdir: None,
                xdg_config_home: None,
                mode: RegistrationMode::Automatic,
                platform: Platform::Macos,
            },
        )
        .unwrap();
        assert_eq!(report.symlink, SymlinkOutcome::Created);
        assert_eq!(report.shell_path, ShellPathOutcome::Unwritable);
        assert_eq!(fs::read_to_string(&rc).unwrap(), "# managed by nix\n");
    }

    #[test]
    fn automatic_eligibility_rejects_dev_npm_temp_and_dmg_paths() {
        let temp = tempfile::tempdir().unwrap();
        let fake_tmp = temp.path().join("sys-tmp");
        let excluded_temps = [fake_tmp.as_path()];

        // Self-contained persistent macOS bundle succeeds on packaged channels.
        let (mac_shell, mac_maka) = make_self_contained_macos_app(&temp.path().join("Apps"));
        assert_eq!(
            resolve_automatic_maka_binary(
                &mac_shell,
                Channel::Nightly,
                &excluded_temps,
                Platform::Macos,
            ),
            Some(mac_maka)
        );

        // Development builds are always rejected regardless of CARGO_TARGET_DIR layout.
        let (custom_dev_shell, _) =
            make_self_contained_linux_dir(&temp.path().join(".cache/maka-build/debug"));
        assert_eq!(
            resolve_automatic_maka_binary(
                &custom_dev_shell,
                Channel::Dev,
                &excluded_temps,
                Platform::Linux,
            ),
            None
        );
        assert_eq!(
            resolve_automatic_maka_binary(
                &mac_shell,
                Channel::Dev,
                &excluded_temps,
                Platform::Macos,
            ),
            None
        );

        // Mounted DMG volume is rejected.
        assert_eq!(
            resolve_automatic_maka_binary(
                Path::new("/Volumes/Maka/Maka.app/Contents/MacOS/maka-desktop-shell"),
                Channel::Release,
                &excluded_temps,
                Platform::Macos,
            ),
            None
        );

        // AppTranslocation path is rejected.
        let (translocated, _) =
            make_self_contained_macos_app(&temp.path().join("d/AppTranslocation/ABC/d"));
        assert_eq!(
            resolve_automatic_maka_binary(
                &translocated,
                Channel::Release,
                &excluded_temps,
                Platform::Macos,
            ),
            None
        );

        // npm layout under node_modules is rejected.
        let (npm_shell, _) = make_self_contained_linux_dir(
            &temp
                .path()
                .join("node_modules/@maka-agent/cli-linux-x64-gnu/bin"),
        );
        assert_eq!(
            resolve_automatic_maka_binary(
                &npm_shell,
                Channel::Release,
                &excluded_temps,
                Platform::Linux,
            ),
            None
        );

        // Persistent Linux install succeeds on packaged channels.
        let (linux_shell, linux_maka) =
            make_self_contained_linux_dir(&temp.path().join("local/share/maka"));
        assert_eq!(
            resolve_automatic_maka_binary(
                &linux_shell,
                Channel::Release,
                &excluded_temps,
                Platform::Linux,
            ),
            Some(linux_maka)
        );

        // Paths under excluded temp directories are rejected.
        let (tmp_shell, _) = make_self_contained_linux_dir(&fake_tmp.join("maka"));
        assert_eq!(
            resolve_automatic_maka_binary(
                &tmp_shell,
                Channel::Release,
                &excluded_temps,
                Platform::Linux,
            ),
            None
        );
    }
}
