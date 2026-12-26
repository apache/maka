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

use clap::{Args, Parser, Subcommand};
use maka_host_runtime::HostError;
use std::{future::Future, io::IsTerminal, path::PathBuf, pin::Pin, process::ExitCode};

use crate::{candidate, code, operation::UPDATE_TIMEOUT_MS, serve};

#[derive(Parser)]
#[command(name = "maka", version, about = "Maka")]
pub(super) struct Cli {
    #[command(flatten)]
    terminal: Option<crate::terminal_args::Args>,
    /// Total observation budget for a finite Host operation, including cleanup.
    #[arg(long, global = true, value_parser = clap::value_parser!(u64).range(1..=900_000))]
    timeout_ms: Option<u64>,
    #[arg(long, hide = true)]
    operation_worker: bool,
    #[arg(long, hide = true)]
    operation_stdout_tty: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Open the desktop shell connected to a business Host Root.
    Desktop(crate::desktop::Args),
    /// Open the NSH terminal shell (connects to or starts the selected Host).
    TerminalShell(crate::terminal_args::Args),
    /// Run a headless Agent prompt, or continue, wait on or answer its Session.
    Run(crate::run::Args),
    /// Invite people to a Room, join one or leave it.
    Room(crate::room::Args),
    /// Run or inspect one bounded Cloud Session activation.
    #[command(subcommand)]
    Activation(crate::activation::Command),
    /// Author, inspect and serve plugin applications.
    #[command(subcommand)]
    Application(crate::application::Command),
    /// Run a self-hosted relay for remote access.
    Relay(crate::relay::Relay),
    /// Run or manage a self-hosted Maka Server.
    #[command(subcommand)]
    Server(crate::server::ServerCommand),
    /// Manage the native runtime host.
    #[command(subcommand)]
    Host(HostCommand),
    /// Execute a journaled Code Mode cell read from stdin.
    Code(code::Args),
    /// Serve Agent Client Protocol v1 and v2 over stdin/stdout.
    Acp(crate::acp::Args),
    /// Export or open an immutable Session checkpoint.
    #[command(subcommand)]
    Checkpoint(crate::checkpoint::Command),
    /// Inspect the committed execution log.
    Inspect(Log),
    /// Diagnose commands and manage native sandbox setup.
    #[command(subcommand)]
    Sandbox(crate::sandbox::Command),
    /// Check for and install updates on this build's release channel.
    Update(crate::update::Args),
    /// Register this installation's CLI symlink and shell PATH entry (used by installers).
    #[cfg(unix)]
    #[command(hide = true, name = "install-cli-path")]
    InstallCliPath,
    /// Manage browser extension connector setup and native host registration.
    #[command(subcommand)]
    Browser(BrowserCommand),
}

#[derive(Subcommand)]
enum HostCommand {
    /// Download and verify an exact native CLI package without installing or starting it.
    Fetch(crate::distribution::Fetch),
    /// Prepare remote access and manage credentials and native peers.
    #[command(subcommand)]
    Access(crate::access::Access),
    /// Initialize an empty native State Root, or verify its existing identity.
    Init(crate::initialize::Init),
    /// Enroll a State Root with a self-hosted Maka Server.
    Join(crate::server::HostJoin),
    /// Disconnect a State Root from its joined external Maka Server.
    Leave(crate::server::HostLeave),
    /// Show, set, or clear persistent Public Relay settings for remote access.
    #[command(subcommand)]
    Relay(crate::host_relay::HostRelay),
    /// Install this native executable as the root's managed Host.
    Install(crate::deployment::Install),
    /// Install or reuse native code, activate it, and optionally prepare Desktop pairing.
    Setup(crate::deployment::Setup),
    /// Activate an installed Host and report its verified loopback endpoint.
    Activate(crate::deployment::Activate),
    /// Connect an installed Host to stdin/stdout using the client wire protocol.
    Connect(crate::deployment::Connect),
    /// Update code and optional deployment configuration at a safe boundary.
    Update(crate::deployment::Update),
    /// Download a verified native release and update at a safe boundary.
    Upgrade(crate::deployment::Upgrade),
    /// Observe or configure unattended native nightly updates.
    UpdatePolicy(crate::deployment::UpdatePolicy),
    #[command(hide = true)]
    AutoUpdate(crate::deployment::AutoUpdate),
    /// Finish an interrupted deployment update without choosing another target.
    Reconcile(crate::deployment::Expected),
    /// Stop a deployment without changing its configuration or pending update.
    Stop(crate::deployment::Control),
    /// Restart the current deployment without applying a pending update.
    Restart(crate::deployment::Control),
    /// Revoke startup and unregister its service, retaining State Root data.
    Uninstall(crate::deployment::Control),
    /// Observe a Host or managed deployment without starting or changing it.
    Status(crate::deployment::Status),
    /// Read or follow captured Host diagnostics without starting it.
    Logs(crate::deployment::Logs),
    /// Retire the exact current Host when idle, or explicitly interrupt its work.
    Retire {
        #[command(flatten)]
        root: Root,
        #[arg(long)]
        expected_host_epoch: Option<String>,
        /// Permit interrupting other clients and non-cooperative resources.
        #[arg(long)]
        allow_interrupt_active_tasks: bool,
    },
    /// Coordinate automatic local startup for a trusted UI launcher.
    #[command(hide = true)]
    Ensure(crate::startup::Ensure),
    /// Run a discoverable ephemeral Host under its launcher.
    Candidate(candidate::Candidate),
    /// Run only the currently admitted supervised deployment.
    #[command(hide = true)]
    ServiceRun(crate::deployment::ServiceRun),
    /// Serve a native State Root over a private local endpoint.
    Serve(serve::Serve),
}

#[derive(Args)]
pub(super) struct Root {
    #[arg(long, value_name = "DIRECTORY")]
    pub(super) root: PathBuf,
}

#[derive(Args)]
pub(super) struct OptionalRoot {
    /// Native State Root (defaults to this account's Maka runtime-host-rust directory).
    #[arg(long, value_name = "DIRECTORY")]
    pub(super) root: Option<PathBuf>,
}

impl OptionalRoot {
    pub(super) async fn resolve(&self) -> Result<PathBuf, HostError> {
        match &self.root {
            Some(root) => Ok(root.clone()),
            None => tokio::task::spawn_blocking(default_root_dir).await?,
        }
    }
}

pub(super) fn shell_quote_arg(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

pub(super) fn root_flag_suffix(explicit_root: Option<&std::path::Path>) -> String {
    match explicit_root {
        Some(root) => format!(" --root {}", shell_quote_arg(&root.display().to_string())),
        None => String::new(),
    }
}

pub(super) fn default_root_dir() -> Result<PathBuf, HostError> {
    Ok(maka_event_log::root::RootNamespaces::for_current_account()?
        .ownership
        .parent()
        .ok_or("missing account data directory")?
        .join("runtime-host-rust"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OutputMode {
    Json,
    Human,
}

impl OutputMode {
    pub(super) fn resolve(json: bool, stdout_tty: bool) -> Self {
        if json || !stdout_tty {
            Self::Json
        } else {
            Self::Human
        }
    }
}

#[derive(Args)]
struct Log {
    #[arg(long, value_name = "DIRECTORY")]
    root: PathBuf,
    #[arg(long)]
    session: String,
    #[arg(long)]
    through: Option<u64>,
    #[arg(long)]
    after: Option<u64>,
}

impl Cli {
    pub(super) fn is_terminal_shell(&self) -> bool {
        self.command.is_none() || matches!(self.command, Some(Command::TerminalShell(_)))
    }

    #[cfg(unix)]
    pub(super) fn is_host_service(&self) -> bool {
        matches!(
            self.command,
            Some(Command::Host(HostCommand::ServiceRun(_)))
        )
    }

    pub(super) fn is_relay(&self) -> bool {
        matches!(self.command, Some(Command::Relay(_)))
    }

    pub(super) fn logs_to_stderr(&self) -> bool {
        // Interactive products own the terminal; only headless roles write logs
        // to stderr. Libraries never install a process-global subscriber.
        matches!(
            self.command,
            Some(
                Command::Host(_)
                    | Command::Application(crate::application::Command::Serve(_))
                    | Command::Relay(_)
                    | Command::Server(_)
                    | Command::Code(_)
                    | Command::Acp(_)
                    | Command::Run(_)
                    | Command::Room(_)
                    | Command::Activation(_)
            )
        )
    }

    pub(super) fn error_exit_code(&self) -> u8 {
        if matches!(self.command, Some(Command::Host(HostCommand::Candidate(_)))) {
            70
        } else {
            1
        }
    }

    fn host_timeout(&self) -> std::time::Duration {
        let default = match &self.command {
            Some(Command::Host(
                HostCommand::Status(_)
                | HostCommand::Logs(_)
                | HostCommand::Relay(crate::host_relay::HostRelay::Show(_)),
            )) => 15_000,
            Some(Command::Host(HostCommand::AutoUpdate(_))) => UPDATE_TIMEOUT_MS,
            _ => 180_000,
        };
        std::time::Duration::from_millis(self.timeout_ms.unwrap_or(default))
    }

    pub(super) async fn run(self) -> Result<std::process::ExitCode, HostError> {
        if self.command.is_some() && self.terminal.is_some() {
            return Err("terminal options cannot be combined with a CLI command".into());
        }
        let finite = matches!(&self.command, Some(Command::Host(command)) if !matches!(command,
            HostCommand::Candidate(_) | HostCommand::Serve(_) | HostCommand::ServiceRun(_)
            | HostCommand::Connect(_) | HostCommand::Ensure(_))
            && !matches!(command, HostCommand::Logs(logs) if logs.follow));
        if finite {
            let timeout = self.host_timeout();
            if !self.operation_worker {
                use crate::operation::Input;
                let input = match &self.command {
                    Some(Command::Host(HostCommand::Init(args))) if args.settings_stdin => {
                        Input::Settings
                    }
                    Some(Command::Host(HostCommand::Join(args))) if args.token_stdin => {
                        Input::JoinToken
                    }
                    _ => Input::None,
                };
                return crate::operation::observe(timeout, input)
                    .await
                    .map(|()| std::process::ExitCode::SUCCESS);
            }
            let result = crate::operation::scope(timeout, self.execute()).await;
            if let Err(error) = &result
                && error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|error| error.kind() == std::io::ErrorKind::WouldBlock)
            {
                // The executor did not admit this operation. Retrying must
                // still re-read deployment authority, never remove its lock.
                eprintln!("MAKA_HOST_ERROR {{\"kind\":\"busy\"}}");
            }
            return result;
        }
        if self.timeout_ms.is_some()
            && !matches!(&self.command, Some(Command::Host(_) | Command::Sandbox(_)))
        {
            return Err(
                "--timeout-ms is only supported by finite Host and sandbox commands".into(),
            );
        }
        self.execute().await
    }

    // Keep dispatch out of the poll stack shared with the selected command.
    fn execute(self) -> CommandFuture {
        let stdout_tty = self.operation_stdout_tty || std::io::stdout().is_terminal();
        let Some(command) = self.command else {
            return command_exit(async move {
                self.terminal
                    .unwrap_or_default()
                    .run()
                    .await
                    .map_err(Into::into)
            });
        };
        match command {
            Command::Desktop(args) => Box::pin(args.run()),
            Command::TerminalShell(args) => {
                command_exit(async move { args.run().await.map_err(Into::into) })
            }
            Command::Run(args) => Box::pin(args.run()),
            Command::Room(args) => command_exit(args.run()),
            Command::Activation(args) => Box::pin(args.run()),
            Command::Application(args) => command_exit(args.run()),
            Command::Relay(args) => command_exit(args.run()),
            Command::Server(args) => command_exit(args.run(stdout_tty)),
            Command::Sandbox(args) => Box::pin(args.run(self.timeout_ms)),
            Command::Host(HostCommand::Fetch(args)) => command_exit(args.run()),
            Command::Host(HostCommand::Access(args)) => command_exit(args.run(stdout_tty)),
            Command::Host(HostCommand::Candidate(args)) => command_exit(args.run()),
            Command::Host(HostCommand::Ensure(args)) => command_exit(args.run()),
            Command::Host(HostCommand::Install(args)) => command_exit(args.run()),
            Command::Host(HostCommand::Setup(args)) => command_exit(args.run(stdout_tty)),
            Command::Host(HostCommand::Activate(args)) => command_exit(args.run()),
            Command::Host(HostCommand::Connect(args)) => command_exit(args.run()),
            Command::Host(HostCommand::Update(args)) => command_exit(args.run()),
            Command::Host(HostCommand::Upgrade(args)) => command_exit(args.run()),
            Command::Host(HostCommand::UpdatePolicy(args)) => command_exit(args.run()),
            Command::Host(HostCommand::AutoUpdate(args)) => command_exit(args.run()),
            Command::Host(HostCommand::Reconcile(args)) => command_exit(args.reconcile()),
            Command::Host(HostCommand::Stop(args)) => {
                command_exit(args.run(crate::deployment::ControlAction::Stop))
            }
            Command::Host(HostCommand::Restart(args)) => {
                command_exit(args.run(crate::deployment::ControlAction::Restart))
            }
            Command::Host(HostCommand::Uninstall(args)) => {
                command_exit(args.run(crate::deployment::ControlAction::Uninstall))
            }
            Command::Host(HostCommand::Init(args)) => command_exit(args.run()),
            Command::Host(HostCommand::Join(args)) => command_exit(args.run(stdout_tty)),
            Command::Host(HostCommand::Leave(args)) => command_exit(args.run(stdout_tty)),
            Command::Host(HostCommand::Relay(args)) => command_exit(args.run(stdout_tty)),
            Command::Host(HostCommand::Serve(args)) => command_exit(args.run()),
            Command::Host(HostCommand::ServiceRun(args)) => command_exit(args.run()),
            Command::Host(HostCommand::Status(args)) => command_exit(args.run()),
            Command::Host(HostCommand::Logs(args)) => command_exit(args.run()),
            Command::Host(HostCommand::Retire {
                root,
                expected_host_epoch,
                allow_interrupt_active_tasks,
            }) => command_exit(async move {
                let mut client = crate::host_client::HostClient::connect(&root.root, None).await?;
                let result = client
                    .retire(
                        expected_host_epoch.as_deref(),
                        allow_interrupt_active_tasks,
                        false,
                    )
                    .await?;
                drop(client);
                println!("{}", serde_json::to_string(&result)?);
                Ok(())
            }),
            Command::Checkpoint(args) => command_exit(args.run()),
            Command::Code(args) => command_exit(code::run(args)),
            Command::Acp(args) => command_exit(crate::acp::run(args)),
            Command::Inspect(args) => command_exit(async move {
                let store = crate::application::open_store(args.root).await?;
                let inspection = async {
                    let session = store.session(&args.session).await?;
                    session
                        .get::<serde_json::Value>()
                        .await?
                        .ok_or(maka_event_log::StoreError::SessionNotFound)?;
                    let data = store.data_writer()?;
                    maka_agent_state::session_history::inspection::read_page(
                        &data,
                        session.id(),
                        args.through,
                        args.after,
                    )
                    .await
                }
                .await;
                let closed = store.shutdown().await;
                let inspection = inspection?;
                closed?;
                println!("{}", serde_json::to_string(&inspection)?);
                Ok(())
            }),
            Command::Update(args) => command_exit(args.run()),
            #[cfg(unix)]
            Command::InstallCliPath => command_exit(async move {
                let exe = std::env::current_exe()?;
                let path_env = std::env::var_os("PATH");
                let report =
                    maka_updater::cli_path::register_for_installer(&exe, path_env.as_deref())?;
                let (stdout, stderr) = maka_updater::cli_path::format_installer_summary(&report);
                if let Some(message) = stdout {
                    println!("{message}");
                }
                if let Some(message) = stderr {
                    eprintln!("{message}");
                }
                Ok(())
            }),
            Command::Browser(args) => Box::pin(args.run()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
enum BrowserProvider {
    Maka,
    Chatgpt,
}

impl BrowserProvider {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Maka => "maka",
            Self::Chatgpt => "chatgpt",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
enum BrowserFamilyArg {
    Chrome,
    Chromium,
}

impl BrowserFamilyArg {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Chrome => "chrome",
            Self::Chromium => "chromium",
        }
    }
}

#[derive(Subcommand, Debug)]
enum BrowserCommand {
    /// Register the current-user native messaging host for a browser extension.
    Install {
        /// Browser extension provider adapter (defaults to maka).
        #[arg(long, value_enum)]
        provider: Option<BrowserProvider>,
        /// Installed Chrome/Chromium extension ID (32-character a-p string; defaults to the official Chrome Web Store ID for maka).
        #[arg(long)]
        extension_id: Option<String>,
        /// Configure on-demand ChatGPT host handoff instead of static registration.
        #[arg(long)]
        on_demand: bool,
        /// Browser family for on-demand ChatGPT handoff (defaults to chrome).
        #[arg(long, value_enum, requires = "on_demand")]
        browser: Option<BrowserFamilyArg>,
    },
    /// Remove exact current-user native messaging host registrations created by Maka.
    Uninstall {
        /// Browser extension provider adapter (defaults to maka).
        #[arg(long, value_enum)]
        provider: Option<BrowserProvider>,
    },
    /// Export the bundled Maka browser extension source into an empty directory.
    Extension {
        /// Absolute path to an empty target directory.
        #[arg(long)]
        output: PathBuf,
    },
    /// Restore any original browser native messaging host captured by on-demand handoff.
    Restore,
}

impl BrowserCommand {
    fn canonical_args(self) -> Result<Vec<std::ffi::OsString>, HostError> {
        let mut args: Vec<std::ffi::OsString> = vec!["browser".into()];
        match self {
            Self::Install {
                provider,
                extension_id,
                on_demand,
                browser,
            } => {
                if on_demand && provider != Some(BrowserProvider::Chatgpt) {
                    return Err("--on-demand requires --provider chatgpt".into());
                }
                if provider == Some(BrowserProvider::Chatgpt) && extension_id.is_none() {
                    return Err("--provider chatgpt requires --extension-id".into());
                }
                args.push("install".into());
                if let Some(provider) = provider {
                    args.push("--provider".into());
                    args.push(provider.as_str().into());
                }
                if let Some(extension_id) = extension_id {
                    args.push("--extension-id".into());
                    args.push(extension_id.into());
                }
                if on_demand {
                    args.push("--on-demand".into());
                    if let Some(browser) = browser {
                        args.push("--browser".into());
                        args.push(browser.as_str().into());
                    }
                }
            }
            Self::Uninstall { provider } => {
                args.push("uninstall".into());
                if let Some(provider) = provider {
                    args.push("--provider".into());
                    args.push(provider.as_str().into());
                }
            }
            Self::Extension { output } => {
                args.push("extension".into());
                args.push("--output".into());
                args.push(output.into_os_string());
            }
            Self::Restore => {
                args.push("restore".into());
            }
        }
        Ok(args)
    }

    async fn run(self) -> Result<ExitCode, HostError> {
        let args = self.canonical_args()?;
        Ok(maka_computer_use::extension_browser_host::run_setup(args).await)
    }
}

type CommandFuture = Pin<Box<dyn Future<Output = Result<ExitCode, HostError>>>>;

fn command_exit(work: impl Future<Output = Result<(), HostError>> + 'static) -> CommandFuture {
    Box::pin(async move {
        work.await?;
        Ok(ExitCode::SUCCESS)
    })
}

#[cfg(target_os = "macos")]
impl crate::terminal_args::Args {
    async fn run(self) -> Result<(), String> {
        let _ = self.validate()?;
        crate::desktop::exec_shell(
            "__maka-terminal-shell",
            &[
                ("--root", self.root.as_ref().map(|root| root.as_os_str())),
                (
                    "--session",
                    self.session.as_deref().map(std::ffi::OsStr::new),
                ),
            ],
            &[("--no-pixels", self.no_pixels)],
        )
        .map_err(|error| error.to_string())
    }
}

#[cfg(test)]
#[test]
fn auto_update_accepts_forwarded_deadlines() {
    let args = ["maka", "host", "auto-update", "--root-id", &"a".repeat(64)];
    let default = Cli::try_parse_from(args).unwrap();
    assert_eq!(default.host_timeout().as_millis(), 600_000);
    let parse = |ms| Cli::try_parse_from(args.into_iter().chain(["--timeout-ms", ms]));
    for (ms, budget) in [
        ("1", 1),
        ("600000", 600_000),
        ("884355", 884_355),
        ("900000", 900_000),
    ] {
        assert_eq!(parse(ms).unwrap().host_timeout().as_millis(), budget);
    }
    assert!(parse("0").is_err());
    assert!(parse("900001").is_err());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_mode_preserves_json_when_non_tty_or_explicit_flag() {
        assert_eq!(OutputMode::resolve(false, false), OutputMode::Json);
        assert_eq!(OutputMode::resolve(true, false), OutputMode::Json);
        assert_eq!(OutputMode::resolve(true, true), OutputMode::Json);
        assert_eq!(OutputMode::resolve(false, true), OutputMode::Human);
    }

    #[tokio::test]
    async fn optional_root_defaults_to_account_runtime_host_rust_dir() {
        let default_dir = default_root_dir().unwrap();
        assert_eq!(
            default_dir.file_name().and_then(|n| n.to_str()),
            Some("runtime-host-rust")
        );
        let omitted = OptionalRoot { root: None };
        assert_eq!(omitted.resolve().await.unwrap(), default_dir);

        let explicit = OptionalRoot {
            root: Some(PathBuf::from("/tmp/custom-maka-root")),
        };
        assert_eq!(
            explicit.resolve().await.unwrap(),
            PathBuf::from("/tmp/custom-maka-root")
        );
    }

    #[test]
    fn remote_host_commands_accept_omitted_and_explicit_root() {
        for args in [
            &["maka", "host", "serve"][..],
            &["maka", "host", "serve", "--root", "/tmp/r"][..],
            &[
                "maka",
                "host",
                "join",
                "--invite-link",
                "maka://server/v1?url=https://a&invite=t",
            ][..],
            &[
                "maka",
                "host",
                "join",
                "--invite-link",
                "maka://server/v1?url=https://a&invite=t",
                "--root",
                "/tmp/r",
            ][..],
            &["maka", "host", "leave"][..],
            &["maka", "host", "leave", "--root", "/tmp/r", "--json"][..],
            &["maka", "host", "relay", "show"][..],
            &[
                "maka", "host", "relay", "show", "--root", "/tmp/r", "--json",
            ][..],
            &[
                "maka",
                "host",
                "relay",
                "set",
                "https://relay.example.com",
                "--relay-only",
            ][..],
            &[
                "maka",
                "host",
                "relay",
                "set",
                "https://relay.example.com",
                "--root",
                "/tmp/r",
                "--quic-port",
                "7842",
            ][..],
            &["maka", "host", "relay", "clear"][..],
            &["maka", "host", "relay", "clear", "--root", "/tmp/r"][..],
            &["maka", "host", "access", "invite"][..],
            &[
                "maka", "host", "access", "invite", "--root", "/tmp/r", "--json",
            ][..],
            &["maka", "host", "access", "peers"][..],
            &[
                "maka", "host", "access", "peers", "--root", "/tmp/r", "--json",
            ][..],
            &["maka", "host", "access", "revoke", "--peer-id", "abc"][..],
            &[
                "maka",
                "host",
                "access",
                "revoke",
                "--peer-id",
                "abc",
                "--root",
                "/tmp/r",
            ][..],
            &["maka", "host", "access", "prepare", "--principal", "alice"][..],
            &[
                "maka",
                "host",
                "access",
                "prepare",
                "--principal",
                "alice",
                "--root",
                "/tmp/r",
            ][..],
        ] {
            assert!(
                Cli::try_parse_from(args).is_ok(),
                "expected CLI args to parse: {args:?}"
            );
        }
    }
}
