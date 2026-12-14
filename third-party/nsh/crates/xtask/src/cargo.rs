//! The cargo commands xtask starts, each by the cargo that runs xtask.
//!
//! Cargo passes no `--locked` on to the cargo processes a command starts
//! (no environment variable carries it), so `cargo --locked xtask dist`
//! alone still lets every nested build resolve dependencies again and
//! write the lock file it finds. Above all `crates/gpui/Cargo.lock`: the
//! GPUI backend is a workspace of its own, whose lock the outer cargo never
//! reads, and a stale one would be rewritten and the GPUI host shipped
//! from versions no committed lock records. So the tasks' builds say
//! `--locked` themselves ([`command`]) and fail on a stale lock instead.
//! The root workspace's lock is current by the time they run: the outer
//! `cargo run -p xtask` has resolved that same workspace.
//!
//! What those builds write is found in the target directory Cargo resolves
//! for the workspace ([`target_dir`]): `CARGO_TARGET_DIR` or
//! `build.target-dir` move it out of the checkout's `target/`, for the nested
//! builds as for any other.

use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

use anyhow::Context as _;

/// `cargo <subcommand> --locked`: what the tasks build (the distribution,
/// the Android, iOS and web runtimes), so that it is made from the
/// versions the lock files record or not at all. `--locked` follows the
/// subcommand, which every cargo command takes it after (`metadata`,
/// `rustc` and `clippy` too), before any `--` that hands the rest on.
pub(crate) fn command(subcommand: &str) -> Command {
    let mut cmd = unlocked(subcommand);
    cmd.arg("--locked");
    cmd
}

/// `cargo <subcommand>`, free to update the lock file: only where that is
/// the point, the development loop's rebuilds (`cargo run`, after the
/// developer edits a manifest) and nsh-compat's run on a copy of this
/// workspace's lock, which lacks nsh-compat's own packages.
pub(crate) fn unlocked(subcommand: &str) -> Command {
    let mut cmd = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cmd.arg(subcommand);
    cmd
}

/// The target directory of the workspace (the checkout's `target/` unless
/// `CARGO_TARGET_DIR`, `CARGO_BUILD_TARGET_DIR` or a `build.target-dir`
/// setting moves it), where the tasks' cargo builds write: Cargo's own answer
/// (`cargo metadata`), asked once, from the workspace root as the builds run.
pub(crate) fn target_dir() -> anyhow::Result<&'static Path> {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    if let Some(dir) = DIR.get() {
        return Ok(dir);
    }
    let dir = resolve_target_dir(metadata(&crate::android::root()))?;
    Ok(DIR.get_or_init(|| dir))
}

/// `cargo metadata` without dependencies in the workspace at `root`.
fn metadata(root: &Path) -> Command {
    let mut cmd = command("metadata");
    cmd.current_dir(root)
        .args(["--format-version", "1", "--no-deps"]);
    cmd
}

/// The `target_directory` that `metadata` reports.
fn resolve_target_dir(mut metadata: Command) -> anyhow::Result<PathBuf> {
    let output = metadata.output().context("run cargo metadata")?;
    anyhow::ensure!(
        output.status.success(),
        "cargo metadata: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let metadata: serde_json::Value =
        serde_json::from_slice(&output.stdout).context("cargo metadata's output")?;
    metadata["target_directory"]
        .as_str()
        .map(PathBuf::from)
        .context("cargo metadata reports no target_directory")
}

#[cfg(test)]
mod tests {
    use std::{env, path::PathBuf};

    use super::{command, metadata, resolve_target_dir, unlocked};
    use crate::android::root;

    #[test]
    fn locked_follows_the_subcommand_before_any_double_dash() {
        for subcommand in ["build", "rustc", "clippy", "metadata"] {
            let mut cmd = command(subcommand);
            cmd.args(["-p", "nsh-cli", "--", "-D", "warnings"]);
            let args: Vec<_> = cmd.get_args().collect();
            assert_eq!(
                args,
                [
                    subcommand, "--locked", "-p", "nsh-cli", "--", "-D", "warnings"
                ]
            );
        }
    }

    #[test]
    fn the_development_loop_may_update_the_lock() {
        let cmd = unlocked("build");
        let args: Vec<_> = cmd.get_args().collect();
        assert_eq!(args, ["build"]);
    }

    #[test]
    fn the_target_directory_follows_cargo_target_dir() {
        let dir = env::temp_dir().join("nsh-xtask-target-dir-env");
        let mut cmd = metadata(&root());
        cmd.env("CARGO_TARGET_DIR", &dir)
            .env_remove("CARGO_BUILD_TARGET_DIR");
        assert_eq!(resolve_target_dir(cmd).unwrap(), resolved(dir));
    }

    #[test]
    fn the_target_directory_follows_the_build_target_dir_setting() {
        let dir = env::temp_dir().join("nsh-xtask-target-dir-config");
        let mut cmd = metadata(&root());
        cmd.env_remove("CARGO_TARGET_DIR")
            .env_remove("CARGO_BUILD_TARGET_DIR")
            .arg("--config")
            .arg(format!(
                "build.target-dir={}",
                serde_json::Value::from(dir.to_str().unwrap())
            ));
        assert_eq!(resolve_target_dir(cmd).unwrap(), resolved(dir));
    }

    /// The target directory Cargo resolves when `dir` is asked for: `dir`,
    /// except with huacnlee/cargo, which ignores the setting and always
    /// keeps the checkout's `target/` (what it reports with none).
    fn resolved(dir: PathBuf) -> PathBuf {
        let version = unlocked("-V").output().unwrap();
        if !String::from_utf8_lossy(&version.stdout).contains("huacnlee/cargo") {
            return dir;
        }
        let mut cmd = metadata(&root());
        cmd.env_remove("CARGO_TARGET_DIR")
            .env_remove("CARGO_BUILD_TARGET_DIR");
        resolve_target_dir(cmd).unwrap()
    }
}
