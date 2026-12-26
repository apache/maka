//! Offline builds of an app's Rust (`nsh vendor`, `--offline`).
//!
//! `nsh vendor`, run once with a network, writes the generated workspace
//! (`.nsh/rust`, with the GPUI and terminal hosts' own) and runs
//! `cargo vendor` over it and the app's crates into `<app>/.nsh/vendor`,
//! with the source replacement Cargo prints for it (`config.toml`).
//! A build with `--offline` then runs every
//! Cargo it starts offline, and with that replacement when the app has
//! one: the crates come from the vendored directory, never the network.

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

use anyhow::Context as _;

use super::{RustApp, cargo};

/// The vendored sources of an app, below its directory.
pub(crate) const DIR: &str = ".nsh/vendor";

/// The source replacement Cargo printed for them, in [`DIR`].
const CONFIG: &str = "config.toml";

/// Whether this command builds offline, and the vendored sources'
/// configuration it gives Cargo (`None`: none, Cargo's caches only).
static OFFLINE: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Has every Cargo this command starts run offline, with the vendored
/// sources of the app in `app_dir` when it has them (`nsh vendor`). Once
/// per command; later calls change nothing.
pub(crate) fn go_offline(app_dir: &Path) -> anyhow::Result<()> {
    let config = match config_in(&app_dir.join(DIR))? {
        Some(config) => Some(config),
        None => {
            crate::ui::debug(format!(
                "offline: no vendored sources in {}, Cargo's caches only",
                app_dir.join(DIR).display()
            ));
            None
        }
    };
    let _ = OFFLINE.set(config);
    Ok(())
}

/// The configuration of the vendored sources in `dir`, made to name `dir`
/// where it is now: a vendored directory moved or checked out elsewhere
/// (a build sandbox) still works.
fn config_in(dir: &Path) -> anyhow::Result<Option<PathBuf>> {
    let path = dir.join(CONFIG);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Ok(None);
    };
    let dir = dunce::canonicalize(dir).with_context(|| format!("{}", dir.display()))?;
    let pointed = point_at(&text, &dir);
    if pointed == text {
        return Ok(Some(path));
    }
    // A read-only checkout (a build sandbox) keeps its copy: the one that
    // names where it is now goes to the temporary directory.
    if std::fs::write(&path, &pointed).is_ok() {
        return Ok(Some(path));
    }
    let temp = std::env::temp_dir().join(format!("nsh-vendor-{}.toml", std::process::id()));
    std::fs::write(&temp, &pointed).with_context(|| format!("write {}", temp.display()))?;
    Ok(Some(temp))
}

/// `config` (Cargo's source replacement for vendored sources) with its
/// `directory` keys naming `dir`.
fn point_at(config: &str, dir: &Path) -> String {
    let value = toml_string(&dir.to_string_lossy());
    let mut out = String::with_capacity(config.len());
    for line in config.lines() {
        let key = line.split('=').next().unwrap_or_default().trim();
        if key == "directory" && line.contains('=') {
            out.push_str("directory = ");
            out.push_str(&value);
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

/// `s` as a TOML basic string.
fn toml_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `cargo`, for a command of the app's builds: offline, with its vendored
/// sources, when the command is ([`go_offline`]). The subcommand follows.
pub(crate) fn cargo_command() -> Command {
    let mut cmd = Command::new(cargo());
    if let Some(offline) = OFFLINE.get() {
        cmd.env("CARGO_NET_OFFLINE", "true");
        if let Some(config) = offline {
            cmd.arg("--config").arg(config);
        }
    }
    cmd
}

impl RustApp {
    /// Vendors the crates its builds take from crates.io and Git into
    /// `<app>/.nsh/vendor` ([`DIR`]), for builds with no network.
    pub(crate) fn vendor(&self) -> anyhow::Result<PathBuf> {
        let out = self.dir.join(DIR);
        let crates: Vec<PathBuf> = self
            .crates
            .iter()
            .filter(|c| !c.is_fetched())
            .map(|c| c.dir().join("Cargo.toml"))
            .filter(|m| m.is_file())
            .collect();
        // The GPUI and terminal hosts' workspaces too, when they resolve
        // (an nsh from crates.io before the terminal backend lacks its
        // crates): without them only those hosts need the network.
        let hosts: Vec<PathBuf> = [self.gpui_workspace(), self.tui_workspace()]
            .into_iter()
            .filter_map(Result::ok)
            .map(|ws| ws.join("Cargo.toml"))
            .collect();
        let step = crate::ui::Step::start("vendoring the app's crates");
        let mut result = self.cargo_vendor(&out, hosts.iter().chain(&crates));
        if result.is_err() {
            result = self.cargo_vendor(&out, crates.iter());
        }
        let config = result?;
        std::fs::write(out.join(CONFIG), config)
            .with_context(|| format!("write {}", out.join(CONFIG).display()))?;
        config_in(&out)?;
        step.done(format!("vendored the app's crates into {}", out.display()));
        Ok(out)
    }

    /// Runs `cargo vendor` of the generated workspace and `manifests` into
    /// `out`; the source replacement it prints.
    fn cargo_vendor<'a>(
        &self,
        out: &Path,
        manifests: impl Iterator<Item = &'a PathBuf>,
    ) -> anyhow::Result<String> {
        let mut cmd = Command::new(cargo());
        cmd.arg("vendor")
            .arg("--versioned-dirs")
            .arg("--manifest-path")
            .arg(self.workspace.join("Cargo.toml"));
        for manifest in manifests {
            cmd.arg("--sync").arg(manifest);
        }
        cmd.arg(out).current_dir(&self.workspace);
        let output = cmd.output().context("run cargo vendor")?;
        if !output.status.success() {
            return Err(crate::ui::failure(
                "cargo vendor failed",
                String::from_utf8_lossy(&output.stderr).into_owned(),
            ));
        }
        String::from_utf8(output.stdout).context("cargo vendor printed no UTF-8")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendored_config_follows_its_directory() {
        let config = "[source.crates-io]\nreplace-with = \"vendored-sources\"\n\n\
            [source.\"git+https://github.com/o/r\"]\ngit = \"https://github.com/o/r\"\nreplace-with = \"vendored-sources\"\n\n\
            [source.vendored-sources]\ndirectory = \"/old/place/.nsh/vendor\"\n";
        let pointed = point_at(config, Path::new("/build/src/app/.nsh/vendor"));
        assert!(pointed.contains("directory = \"/build/src/app/.nsh/vendor\"\n"));
        assert!(!pointed.contains("/old/place"));
        assert!(pointed.contains("replace-with = \"vendored-sources\""));
        assert_eq!(
            point_at(&pointed, Path::new("/build/src/app/.nsh/vendor")),
            pointed
        );
        assert_eq!(toml_string(r#"C:\a "b""#), r#""C:\\a \"b\"""#);
    }

    #[test]
    fn a_vendored_app_reads_its_config_where_it_is() {
        let dir = std::env::temp_dir().join(format!("nsh-vendor-test-{}", std::process::id()));
        let vendor = dir.join(DIR);
        std::fs::create_dir_all(&vendor).unwrap();
        assert!(config_in(&vendor).unwrap().is_none());
        std::fs::write(
            vendor.join(CONFIG),
            "[source.vendored-sources]\ndirectory = \"/elsewhere\"\n",
        )
        .unwrap();
        let config = config_in(&vendor).unwrap().unwrap();
        let text = std::fs::read_to_string(config).unwrap();
        let here = dunce::canonicalize(&vendor).unwrap();
        assert_eq!(
            text,
            format!(
                "[source.vendored-sources]\ndirectory = {}\n",
                toml_string(&here.to_string_lossy())
            )
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
