//! `nsh upgrade`: replaces the installed distribution (`~/.nsh`,
//! `%LOCALAPPDATA%\nsh`, wherever the install script put it) with the latest
//! release or nightly build on GitHub Releases, the same archives the install
//! scripts download, checked against their `.sha256`.
//!
//! The channel a build is on is stamped at build time (`NSH_CHANNEL`, set by
//! the release workflow's nightly run), so `nsh upgrade` stays on it;
//! naming a channel switches (`nsh upgrade nightly`, as `rustup update
//! nightly`). The latest release is read from the redirect of
//! `releases/latest` and the nightly's revision from its `nsh-release.json`,
//! neither of them an API call, so no rate limit applies. The directory is
//! swapped by `nsh_updater`'s installation, which also handles Windows'
//! running executable; the components installed beside it
//! (`crate::component`) are added again by the new nsh. NSH's home
//! (`~/.nsh`) is by default the distribution's directory itself: what NSH
//! keeps there and no release ships ([`HOME_ENTRIES`]) is set aside while
//! the directory is replaced, then put back.

use std::{
    fs,
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context as _, bail};
use nsh_updater::install::Installation;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use ureq::{config::ConfigBuilder, typestate::AgentScope};

use crate::{runtime, ui};

/// Where the releases are published.
const REPOSITORY: &str = "longbridge/nsh";
/// The nightly release's tag, moved to each build.
const NIGHTLY: &str = "nightly";
/// The nightly's description of itself, an asset of the release.
const RELEASE_INFO: &str = "nsh-release.json";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(60);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// A release channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum Channel {
    /// The releases (`vX.Y.Z`).
    Stable,
    /// The latest `main`, built every night it changes.
    Nightly,
}

impl Channel {
    /// The channel this build was published on.
    pub(crate) fn current() -> Channel {
        if env!("NSH_CHANNEL") == "nightly" {
            Channel::Nightly
        } else {
            Channel::Stable
        }
    }

    fn name(self) -> &'static str {
        match self {
            Channel::Stable => "stable",
            Channel::Nightly => "nightly",
        }
    }
}

/// What NSH keeps in its home (`nsh_bundler::nshm::home`, by default the
/// distribution's own directory, `~/.nsh`) and no release ships: the
/// installed nshm, the builds they share, and the checkout `install.sh
/// --source` builds from. Replacing the distribution keeps them, as the
/// install scripts do.
const HOME_ENTRIES: [&str; 3] = ["nshms", "builds", "source"];

/// `nsh-release.json`.
#[derive(Debug, Deserialize)]
struct ReleaseInfo {
    /// The workspace version it was built at.
    version: String,
    /// The full revision of `main` it was built from.
    commit: String,
    /// The UTC day it was built, `YYYY-MM-DD`; older descriptions lack it.
    #[serde(default)]
    date: Option<String>,
}

/// What the channel offers.
struct Offer {
    /// The release's tag, for its download URLs.
    tag: String,
    /// How it is shown: `0.5.0`, `0.4.0 (abcdef0 nightly 2026-11-10)`.
    label: String,
    /// Whether it differs from this build in the way that matters: a newer
    /// version on the stable channel, another revision on the nightly one,
    /// anything after a switch.
    newer: bool,
}

/// `nsh upgrade [stable|nightly]`.
pub(crate) fn update(channel: Option<Channel>) -> anyhow::Result<()> {
    let current = Channel::current();
    let channel = channel.unwrap_or(current);
    let exe = runtime::cli_exe()?;
    let root = distribution(&exe)?;
    let installation = Installation::directory(&root, &exe)
        .context("the nsh executable is not inside its distribution")?;
    installation.remove_leftovers();
    let kept = kept_dir(&root)?;
    // What an update that stopped before putting it back left aside.
    put_back(&kept, &root)?;
    if !installation.can_install() {
        bail!(
            "cannot write next to {}; update it as the user who installed it",
            ui::path(&root)
        );
    }
    let asset = asset()?;
    let agent = agent();
    // Replacing the directory drops the components: the new nsh adds them
    // again, from its own release.
    let components = crate::component::installed(&root);

    let step = ui::Step::start(format!("checking the {} channel", channel.name()));
    let offer = match channel {
        Channel::Stable => stable(&agent, current)?,
        Channel::Nightly => nightly(&agent, current)?,
    };
    step.finish();
    if !offer.newer {
        ui::done(format!(
            "nsh {} is the latest on the {} channel",
            env!("NSH_VERSION_TEXT"),
            channel.name()
        ));
        // The CLI is current, but a runtime may be left from an earlier
        // release (an update that could not add it again): bring it along.
        let stale = crate::component::stale(&root);
        if !stale.is_empty() {
            let names: Vec<String> = stale.iter().map(|n| (*n).to_owned()).collect();
            crate::component::add_named(&names)?;
        }
        return Ok(());
    }

    let url = asset_url(&offer.tag, &asset);
    let dir = crate::check::cache()?.join("updates");
    fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    let archive = dir.join(format!("{}-{asset}", std::process::id()));
    let result = (|| {
        let step = ui::Step::start(format!("downloading nsh {}", offer.label));
        download(&agent, &url, &archive, &step)?;
        step.finish();
        let step = ui::Step::start(format!("installing into {}", ui::path(&root)));
        set_aside(&root, &kept)?;
        let installed = installation
            .install(&archive)
            .with_context(|| format!("replace {}", root.display()));
        // Into the new distribution, or the old one if it stayed.
        put_back(&kept, &root)?;
        installed?;
        step.finish();
        anyhow::Ok(())
    })();
    let _ = fs::remove_file(&archive);
    result?;

    let installed = std::process::Command::new(&exe)
        .arg("--version")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_else(|| format!("nsh {}", offer.label));
    ui::done(format!("updated to {installed}"));
    if !components.is_empty() {
        let status = std::process::Command::new(&exe)
            .args(["component", "add"])
            .args(&components)
            .status()
            .context("add the components again")?;
        if !status.success() {
            bail!(
                "could not add the components again: run `nsh component add {}`",
                components.join(" ")
            );
        }
    }
    // The app here builds its nshm against the new nsh: in the
    // background, before its next `nsh run`.
    if let Ok(dir) = std::env::current_dir().and_then(|cwd| {
        crate::nshm::app_dir(&cwd).map_err(|e| std::io::Error::other(e.to_string()))
    }) {
        crate::rust_app::spawn_prebuild(&exe, &dir);
    }
    Ok(())
}

/// The distribution's directory holding `exe` (`<root>/bin/nsh`), or why
/// `nsh upgrade` leaves this nsh to whatever installed it.
fn distribution(exe: &Path) -> anyhow::Result<PathBuf> {
    let text = exe.to_string_lossy().replace('\\', "/");
    let managers = [
        (
            "/Cellar/",
            "Homebrew installed this nsh: run `brew upgrade nsh`",
        ),
        (
            "/scoop/apps/",
            "Scoop installed this nsh: run `scoop update nsh`",
        ),
        (
            "/mise/installs/",
            "mise installed this nsh: run `mise upgrade`",
        ),
    ];
    if let Some((_, hint)) = managers.iter().find(|(part, _)| text.contains(part)) {
        bail!("{hint}");
    }
    let root = exe
        .parent()
        .filter(|bin| bin.file_name().is_some_and(|name| name == "bin"))
        .and_then(Path::parent)
        .filter(|root| root.join("runtime").is_dir());
    match root {
        Some(root) => Ok(root.to_owned()),
        None => bail!(
            "{} is not an installed distribution (built from source?); update the checkout \
             with Git, or install a release: https://nsh.dev/docs/installation",
            ui::path(exe)
        ),
    }
}

/// Where [`HOME_ENTRIES`] wait while the distribution `root` is replaced:
/// beside it (a rename needs the same volume), `.<name>-kept`.
fn kept_dir(root: &Path) -> anyhow::Result<PathBuf> {
    let (Some(parent), Some(name)) = (root.parent(), root.file_name()) else {
        bail!("{} has no parent directory", root.display());
    };
    let name = name.to_string_lossy();
    Ok(parent.join(format!(".{}-kept", name.trim_start_matches('.'))))
}

/// Moves the [`HOME_ENTRIES`] of `root` into `kept`; on failure, moves back
/// what it moved.
fn set_aside(root: &Path, kept: &Path) -> anyhow::Result<()> {
    let mut moved = Vec::new();
    let result = (|| {
        for name in HOME_ENTRIES {
            let from = root.join(name);
            if fs::symlink_metadata(&from).is_err() {
                continue;
            }
            fs::create_dir_all(kept).with_context(|| format!("create {}", kept.display()))?;
            fs::rename(&from, kept.join(name))
                .with_context(|| format!("set {} aside", from.display()))?;
            moved.push(name);
        }
        anyhow::Ok(())
    })();
    if result.is_err() {
        for name in moved {
            let _ = fs::rename(kept.join(name), root.join(name));
        }
        let _ = fs::remove_dir(kept);
    }
    result
}

/// Moves what [`set_aside`] put in `kept` back into `root`, then removes
/// `kept`. Nothing to do without `kept`; an entry `root` already has (a
/// release that ships it) is not overwritten, and `kept` stays with it.
fn put_back(kept: &Path, root: &Path) -> anyhow::Result<()> {
    let Ok(entries) = fs::read_dir(kept) else {
        return Ok(());
    };
    let mut left = Vec::new();
    for entry in entries {
        let entry = entry.with_context(|| format!("read {}", kept.display()))?;
        let to = root.join(entry.file_name());
        if fs::symlink_metadata(&to).is_ok() {
            left.push(entry.path());
            continue;
        }
        fs::rename(entry.path(), &to).with_context(|| {
            format!(
                "put {} back: move it to {} yourself",
                entry.path().display(),
                to.display()
            )
        })?;
    }
    if !left.is_empty() {
        bail!(
            "{} already exists; what was there before is kept in {}",
            root.join(left[0].file_name().unwrap_or_default()).display(),
            kept.display()
        );
    }
    let _ = fs::remove_dir(kept);
    Ok(())
}

/// The archive of this machine's platform.
fn asset() -> anyhow::Result<String> {
    let host = host()?;
    Ok(if cfg!(windows) {
        format!("nsh-{host}.zip")
    } else {
        format!("nsh-{host}.tar.gz")
    })
}

/// This machine's platform as release assets name it (`macos-arm64`).
pub(crate) fn host() -> anyhow::Result<&'static str> {
    Ok(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "macos-arm64",
        ("macos", "x86_64") => "macos-x86_64",
        ("linux", "x86_64") => "linux-x86_64",
        ("linux", "aarch64") => "linux-arm64",
        ("windows", "x86_64") => "windows-x86_64",
        ("windows", "aarch64") => "windows-arm64",
        (os, arch) => bail!("no prebuilt nsh for {os} {arch}; build it from source"),
    })
}

/// The release this build was published as: its tag (`v0.4.0`, `nightly`),
/// where its components are.
pub(crate) fn own_tag() -> String {
    match Channel::current() {
        Channel::Nightly => NIGHTLY.to_owned(),
        Channel::Stable => format!("v{}", env!("CARGO_PKG_VERSION")),
    }
}

/// The URL of `asset` of the release `tag`.
pub(crate) fn asset_url(tag: &str, asset: &str) -> String {
    format!("https://github.com/{REPOSITORY}/releases/download/{tag}/{asset}")
}

/// Timeouts shared by release and TypeScript downloads.
pub(crate) fn download_config() -> ConfigBuilder<AgentScope> {
    download_config_with_timeouts(CONNECT_TIMEOUT, RESPONSE_TIMEOUT, DOWNLOAD_TIMEOUT)
}

fn download_config_with_timeouts(
    connect: Duration,
    response: Duration,
    total: Duration,
) -> ConfigBuilder<AgentScope> {
    ureq::Agent::config_builder()
        .timeout_resolve(Some(connect))
        .timeout_connect(Some(connect))
        .timeout_recv_response(Some(response))
        .timeout_per_read(Some(response))
        .timeout_global(Some(total))
}

/// Errors as statuses, redirects not followed: `releases/latest` names the
/// latest release in its `Location`.
pub(crate) fn agent() -> ureq::Agent {
    download_config()
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .into()
}

/// Follows redirects (the assets are served from another host).
fn get(agent: &ureq::Agent, url: &str) -> anyhow::Result<ureq::http::Response<ureq::Body>> {
    let mut url = url.to_owned();
    for _ in 0..10 {
        let response = agent
            .get(&url)
            .call()
            .with_context(|| format!("GET {url}"))?;
        let status = response.status();
        if !status.is_redirection() {
            if !status.is_success() {
                bail!("GET {url}: {status}");
            }
            return Ok(response);
        }
        url = location(&response).with_context(|| format!("GET {url}: {status}"))?;
    }
    bail!("GET {url}: too many redirects")
}

fn location(response: &ureq::http::Response<ureq::Body>) -> Option<String> {
    response
        .headers()
        .get("location")?
        .to_str()
        .ok()
        .map(str::to_owned)
}

fn stable(agent: &ureq::Agent, current: Channel) -> anyhow::Result<Offer> {
    let url = format!("https://github.com/{REPOSITORY}/releases/latest");
    let response = agent
        .get(&url)
        .call()
        .with_context(|| format!("GET {url}"))?;
    let tag = location(&response)
        .as_deref()
        .and_then(tag_of)
        .with_context(|| format!("GET {url}: {} names no release", response.status()))?;
    let version = semver::Version::parse(tag.trim_start_matches('v'))
        .with_context(|| format!("the latest release, {tag}, has no version"))?;
    let this = semver::Version::parse(env!("CARGO_PKG_VERSION")).expect("the package version");
    Ok(Offer {
        label: version.to_string(),
        newer: current != Channel::Stable || version > this,
        tag,
    })
}

/// The tag in a release's URL (`…/releases/tag/<tag>`).
fn tag_of(location: &str) -> Option<String> {
    let (_, tag) = location.rsplit_once("/releases/tag/")?;
    let tag = tag.split(['?', '#']).next()?;
    (!tag.is_empty() && !tag.contains('/')).then(|| tag.to_owned())
}

fn nightly(agent: &ureq::Agent, current: Channel) -> anyhow::Result<Offer> {
    let url = format!("https://github.com/{REPOSITORY}/releases/download/{NIGHTLY}/{RELEASE_INFO}");
    let mut body = get(agent, &url)?.into_body();
    let info: ReleaseInfo = serde_json::from_slice(
        &body
            .with_config()
            .limit(64 * 1024)
            .read_to_vec()
            .with_context(|| format!("GET {url}"))?,
    )
    .with_context(|| format!("{url} is not a release description"))?;
    let short = info.commit.get(..7).unwrap_or(&info.commit);
    Ok(Offer {
        tag: NIGHTLY.to_owned(),
        label: match &info.date {
            Some(date) => format!("{} ({short} nightly {date})", info.version),
            None => format!("{} ({short} nightly)", info.version),
        },
        newer: current != Channel::Nightly || !info.commit.starts_with(env!("NSH_GIT_SHA")),
    })
}

/// Downloads `url` to `to`, checked against `url.sha256`.
pub(crate) fn download(
    agent: &ureq::Agent,
    url: &str,
    to: &Path,
    step: &ui::Step,
) -> anyhow::Result<()> {
    let sum_url = format!("{url}.sha256");
    let sum = get(agent, &sum_url)?
        .into_body()
        .read_to_string()
        .with_context(|| format!("GET {sum_url}"))?;
    let expected = sum
        .split_whitespace()
        .next()
        .filter(|hash| hash.len() == 64)
        .with_context(|| format!("{sum_url} holds no SHA-256"))?
        .to_ascii_lowercase();

    let response = get(agent, url)?;
    let total = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok());
    let mut reader = response.into_body().into_reader();
    let mut file = fs::File::create(to).with_context(|| format!("create {}", to.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 256 * 1024];
    let mut done = 0;
    loop {
        let n = reader
            .read(&mut buffer)
            .with_context(|| format!("GET {url}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
        file.write_all(&buffer[..n])
            .with_context(|| format!("write {}", to.display()))?;
        done += n;
        step.status(&match total {
            Some(total) => format!("{} of {}", ui::bytes(done), ui::bytes(total)),
            None => ui::bytes(done),
        });
    }
    file.sync_all()?;
    let actual = crate::hex(&hasher.finalize());
    if actual != expected {
        bail!("the download of {url} does not match its SHA-256");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead as _, BufReader},
        net::{SocketAddr, TcpListener},
        thread::{self, JoinHandle},
    };

    use super::*;

    fn serve(response: &'static [u8], keep_open: bool) -> (SocketAddr, JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut lines = BufReader::new(&mut stream).lines();
            let request = lines.next().unwrap().unwrap();
            for line in lines {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            stream.write_all(response).unwrap();
            if keep_open {
                // Wait for the client to close, with a deadline even if its timeout is broken.
                let _ = stream.read(&mut [0]);
            }
            request
        });
        (address, server)
    }

    fn test_download_config() -> ConfigBuilder<AgentScope> {
        download_config_with_timeouts(
            Duration::from_millis(200),
            Duration::from_millis(400),
            Duration::from_secs(3),
        )
        .proxy(None)
    }

    #[test]
    fn a_silent_proxy_times_out_while_connecting() {
        let (address, server) = serve(b"", true);
        let proxy = ureq::Proxy::new(&format!("http://{address}")).unwrap();
        let agent = test_download_config().proxy(Some(proxy)).build().into();
        let url = "https://127.0.0.1:1/archive";
        let error = get(&agent, url).unwrap_err();
        assert!(format!("{error:#}").contains(url));
        assert!(
            matches!(
                error.downcast_ref::<ureq::Error>(),
                Some(ureq::Error::Timeout(ureq::Timeout::Connect))
            ),
            "{error:#}"
        );
        assert_eq!(server.join().unwrap(), "CONNECT 127.0.0.1:1 HTTP/1.1");
    }

    #[test]
    fn a_stalled_response_body_times_out_while_reading() {
        let (address, server) = serve(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nhello", true);
        let agent = test_download_config().build().into();
        let response = get(&agent, &format!("http://{address}/archive")).unwrap();
        let mut body = Vec::new();
        let error = response
            .into_body()
            .into_reader()
            .read_to_end(&mut body)
            .unwrap_err();
        assert!(
            matches!(
                error
                    .get_ref()
                    .and_then(|err| err.downcast_ref::<ureq::Error>()),
                Some(ureq::Error::Timeout(ureq::Timeout::PerRead))
            ),
            "{error}"
        );
        assert_eq!(body, b"hello");
        assert_eq!(server.join().unwrap(), "GET /archive HTTP/1.1");
    }

    #[test]
    fn a_complete_response_body_is_read() {
        let (address, server) = serve(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello", false);
        let agent = test_download_config().build().into();
        let response = get(&agent, &format!("http://{address}/archive")).unwrap();
        assert_eq!(response.into_body().read_to_vec().unwrap(), b"hello");
        assert_eq!(server.join().unwrap(), "GET /archive HTTP/1.1");
    }

    #[test]
    fn the_latest_release_is_read_from_its_url() {
        assert_eq!(
            tag_of("https://github.com/longbridge/nsh/releases/tag/v0.4.0").as_deref(),
            Some("v0.4.0")
        );
        assert_eq!(tag_of("https://github.com/longbridge/nsh/releases"), None);
        assert_eq!(
            tag_of("https://github.com/longbridge/nsh/releases/tag/"),
            None
        );
    }

    #[test]
    fn only_a_distribution_updates_itself() {
        let dir = std::env::temp_dir().join(format!("nsh-self-update-{}", std::process::id()));
        let exe = dir.join("nsh/bin/nsh");
        fs::create_dir_all(dir.join("nsh/runtime")).unwrap();
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        assert_eq!(distribution(&exe).unwrap(), dir.join("nsh"));
        // A checkout's build.
        assert!(distribution(&dir.join("target/release/nsh")).is_err());
        // Package managers update their own.
        let brew = Path::new("/opt/homebrew/Cellar/nsh/0.4.0/bin/nsh");
        assert!(
            distribution(brew)
                .unwrap_err()
                .to_string()
                .contains("brew upgrade")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// A distribution at `root`: `bin/nsh` and a runtime of `version`.
    fn distribution_at(root: &Path, version: &str) {
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::create_dir_all(root.join("runtime")).unwrap();
        fs::write(root.join("runtime/version"), version).unwrap();
        let exe = root.join("bin/nsh");
        fs::write(&exe, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn an_upgrade_keeps_what_nsh_home_holds() {
        let dir = std::env::temp_dir().join(format!("nsh-self-update-home-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let root = dir.join(".nsh");
        distribution_at(&root, "old");
        fs::write(root.join("README.md"), "old").unwrap();
        fs::create_dir_all(root.join("nshms/icon@1.0.0")).unwrap();
        fs::write(root.join("nshms/icon@1.0.0/nshm.json"), "{}").unwrap();
        fs::create_dir_all(root.join("builds/abc")).unwrap();
        fs::create_dir_all(root.join("source/.git")).unwrap();
        // The release, as `nsh-<host>.tar.gz` holds it: `nsh/...`.
        let release = dir.join("release/nsh");
        distribution_at(&release, "new");
        let archive = dir.join("nsh.tar.gz");
        let gz = flate2::write::GzEncoder::new(
            fs::File::create(&archive).unwrap(),
            flate2::Compression::fast(),
        );
        let mut tar = tar::Builder::new(gz);
        tar.append_dir_all("nsh", &release).unwrap();
        tar.into_inner().unwrap().finish().unwrap();

        let installation = Installation::directory(&root, &root.join("bin/nsh")).unwrap();
        let kept = kept_dir(&root).unwrap();
        assert_eq!(kept, dir.join(".nsh-kept"));
        set_aside(&root, &kept).unwrap();
        installation.install(&archive).unwrap();
        put_back(&kept, &root).unwrap();

        assert_eq!(
            fs::read_to_string(root.join("runtime/version")).unwrap(),
            "new"
        );
        // What the old release shipped and the new one does not goes.
        assert!(!root.join("README.md").exists());
        assert!(root.join("nshms/icon@1.0.0/nshm.json").is_file());
        assert!(root.join("builds/abc").is_dir());
        assert!(root.join("source/.git").is_dir());
        assert!(!kept.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_an_interrupted_upgrade_set_aside_comes_back() {
        let dir = std::env::temp_dir().join(format!("nsh-self-update-kept-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let root = dir.join("nsh");
        distribution_at(&root, "new");
        let kept = kept_dir(&root).unwrap();
        assert_eq!(kept, dir.join(".nsh-kept"));
        fs::create_dir_all(kept.join("nshms/a")).unwrap();
        fs::create_dir_all(kept.join("builds")).unwrap();
        fs::create_dir_all(root.join("builds/shipped")).unwrap();
        // `builds` is in the way: kept, and said so.
        let error = put_back(&kept, &root).unwrap_err().to_string();
        assert!(error.contains("kept in"), "{error}");
        assert!(root.join("nshms/a").is_dir());
        assert!(kept.join("builds").is_dir());
        fs::remove_dir_all(root.join("builds")).unwrap();
        put_back(&kept, &root).unwrap();
        assert!(root.join("builds").is_dir());
        assert!(!kept.exists());
        // Nothing set aside: nothing to do.
        put_back(&kept, &root).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }
}
