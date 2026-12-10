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

use crate::bootstrap_snapshot;
use maka_app_client::BoxFuture;
use maka_updater::ssh::{bootstrap_ssh_root, provision_ssh_runtime};
use maka_workbench::bindings::{
    PreparedSshJoin, SshOnboarding, SshOnboardingInput, SshOnboardingServer,
};
use maka_wsl_bridge::{bootstrap::StaticBootstrapSettings, ssh::quote_command};
use serde::Deserialize;
use std::{
    path::{Path, PathBuf},
    process::{Output, Stdio},
    time::Duration,
};
use tokio::{io::AsyncWriteExt, process::Command, time::timeout};

pub(crate) struct DesktopSshOnboarding {
    local_root: PathBuf,
}

impl DesktopSshOnboarding {
    pub(crate) fn new(local_root: &Path) -> Self {
        Self {
            local_root: local_root.to_owned(),
        }
    }
}

impl SshOnboarding for DesktopSshOnboarding {
    fn prepare(
        &self,
        input: SshOnboardingInput,
        server: SshOnboardingServer,
    ) -> BoxFuture<'_, Result<PreparedSshJoin, String>> {
        Box::pin(async move {
            let SshOnboardingInput {
                target,
                copy_model_config,
            } = input;
            if target.is_empty()
                || target.starts_with('-')
                || target.chars().any(|c| c.is_whitespace() || c.is_control())
            {
                return Err("Enter an SSH host alias or user@host.".into());
            }
            let executable = tokio::task::spawn_blocking(|| which::which("ssh"))
                .await
                .map_err(|error| format!("locate OpenSSH: {error}"))?
                .map_err(|error| format!("OpenSSH (ssh) is required on PATH: {error}"))?;
            let command = move |args: &[&str]| {
                let mut cmd = Command::new(&executable);
                cmd.args([
                    "-T",
                    "-o",
                    "BatchMode=yes",
                    "-o",
                    "StrictHostKeyChecking=yes",
                    "-o",
                    "ClearAllForwardings=yes",
                    "-o",
                    "RemoteCommand=none",
                    "--",
                ])
                .arg(&target)
                .arg(quote_command(args));
                #[cfg(windows)]
                cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
                cmd
            };

            let preflight = timeout(
                Duration::from_secs(20),
                command(&["sh", "-c", r#"set -eu
test "$(uname -s)" = Linux || { echo 'SSH host must run Linux' >&2; exit 1; }
if [ "$(loginctl show-user "$(id -u)" --property=Linger --value)" != yes ]; then
    echo 'Persistent Maka Host requires lingering. Ask an administrator to run sudo loginctl enable-linger for your SSH account, then retry.' >&2
    exit 1
fi
systemctl --user show-environment >/dev/null || {
    echo 'Maka Host requires a running systemd user manager for your SSH account.' >&2
    exit 1
}
"#]).kill_on_drop(true).output(),
            )
            .await
            .map_err(|_| "Timed out checking the SSH host user service")?
            .map_err(|error| format!("Check the SSH host user service: {error}"))?;
            check_status("Check the SSH host user service", preflight)?;

            let (local_settings, network) =
                bootstrap_snapshot::load_bootstrap_snapshot(&self.local_root).await?;
            let runtime = provision_ssh_runtime(
                &command,
                &maka_updater::BuildInfo::current(),
                network.as_ref(),
                &self
                    .local_root
                    .join("clients")
                    .join("ssh")
                    .join("downloads"),
                None,
                |_| {},
            )
            .await
            .map_err(|error| error.to_string())?;

            if !runtime.root_initialized {
                let mut settings = StaticBootstrapSettings::default();
                if copy_model_config {
                    settings.connections = local_settings.connections;
                    settings.default_target = local_settings.default_target;
                    settings.chat_defaults = local_settings.chat_defaults;
                }
                bootstrap_ssh_root(
                    &command,
                    &runtime.executable,
                    &runtime.default_root,
                    &settings,
                )
                .await
                .map_err(|error| error.to_string())?;
            }

            let output = timeout(
                Duration::from_secs(120),
                command(&[
                    &runtime.executable,
                    "host",
                    "setup",
                    "--root",
                    &runtime.default_root,
                    "--mode",
                    "supervised",
                    "--framed",
                ])
                .kill_on_drop(true)
                .output(),
            )
            .await
            .map_err(|_| "Timed out starting the SSH host")?
            .map_err(|error| format!("Start the SSH host: {error}"))?;
            let output = check_status("Start the SSH host", output)?;
            let record = output
                .lines()
                .find_map(|line| line.strip_prefix("__MAKA_NATIVE_HOST_SETUP__"))
                .ok_or("SSH host setup did not report its deployment")?;
            let setup: SetupReceipt = serde_json::from_str(record)
                .map_err(|_| "SSH host setup returned an invalid deployment receipt")?;

            let prepared: PreparedSshJoin = Box::new(move |invite| {
                Box::pin(async move {
                    if invite.server_url != server.server_url
                        || invite.cert_sha256 != server.cert_sha256
                        || invite.allow_insecure_http != server.allow_insecure_http
                    {
                        return Err(
                            "Maka Server changed during SSH setup; reconnect to try again".into(),
                        );
                    }
                    let mut args = vec![
                        runtime.executable.as_str(),
                        "host",
                        "join",
                        &invite.server_url,
                        "--root",
                        &runtime.default_root,
                        "--token-stdin",
                    ];
                    for url in &invite.server_urls {
                        args.extend(["--alt-url", url]);
                    }
                    if let Some(pin) = invite.cert_sha256.as_deref() {
                        args.extend(["--cert-sha256", pin]);
                    }
                    if invite.allow_insecure_http {
                        args.push("--allow-insecure-http");
                    }
                    args.push("--no-config-sync");
                    let joined = timeout(Duration::from_secs(65), async {
                        let mut child = command(&args)
                            .stdin(Stdio::piped())
                            .stdout(Stdio::piped())
                            .stderr(Stdio::piped())
                            .kill_on_drop(true)
                            .spawn()?;
                        let mut stdin = child.stdin.take().expect("piped SSH stdin");
                        let (write, output) = tokio::join!(
                            async {
                                stdin.write_all(invite.token.as_bytes()).await?;
                                stdin.shutdown().await
                            },
                            child.wait_with_output()
                        );
                        let output = output?;
                        if output.status.success() {
                            write?;
                        }
                        Ok::<_, std::io::Error>(output)
                    })
                    .await
                    .map_err(|_| "Timed out joining Maka Server from the SSH host")?
                    .map_err(|error| format!("Join Maka Server from the SSH host: {error}"))?;
                    let joined = check_status("Join Maka Server from the SSH host", joined)?;
                    let receipt: JoinReceipt = serde_json::from_str(joined.trim())
                        .map_err(|_| "Maka Server join returned an invalid receipt")?;
                    if receipt.root_id != setup.deployment.root_id {
                        return Err("SSH Host Root changed during Maka Server onboarding".into());
                    }
                    receipt
                        .root_id
                        .parse()
                        .map_err(|_| "SSH Host returned an invalid Root ID".into())
                })
            });
            Ok(prepared)
        })
    }
}

#[derive(Deserialize)]
struct SetupReceipt {
    deployment: JoinReceipt,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JoinReceipt {
    root_id: String,
}

fn check_status(operation: &str, output: Output) -> Result<String, String> {
    if !output.status.success() {
        return Err(format!(
            "{operation} ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    String::from_utf8(output.stdout).map_err(|_| format!("{operation}: invalid UTF-8 in response"))
}
