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

use super::{Intent, Policy, Record, now_ms, read, write};
use crate::{
    deployment::{
        self, Admission, Deployment, RootId, directory, query, service, store, update::Action,
        updates,
    },
    distribution,
};
use clap::Args;
use maka_event_log::{migration::Migration, root::FileLease};
use maka_host_runtime::HostError;
use semver::Version;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

#[derive(Debug, PartialEq, Eq)]
pub(in crate::deployment) enum Dispatch {
    Skip,
    Handoff {
        executable: PathBuf,
        root_id: String,
    },
    Local {
        current: Deployment,
        pending: Option<Box<updates::Pending>>,
    },
}

pub(in crate::deployment) async fn resolve_dispatch_with(
    directory: &Path,
    root_id: &str,
    current_exe: &Path,
    migrations: &'static [Migration],
) -> Result<Dispatch, HostError> {
    match store::read_handoff_with(directory, migrations).await? {
        store::Handoff::Current(store::Installation::Missing | store::Installation::Incomplete) => {
            Ok(Dispatch::Skip)
        }
        store::Handoff::Current(store::Installation::Installed(current)) => {
            current.validate_record(directory)?;
            if current.root_id != root_id {
                return Err("deployment root identity differs".into());
            }
            if current.admission != Admission::Active {
                return Ok(Dispatch::Skip);
            }
            // Pending can already carry a newer schema while Active still serves
            // old code. Select its executor before any policy writer or migration.
            let pending = query::pending(directory, &current).await?;
            let executor = pending
                .as_ref()
                .map(|pending| &pending.deployment)
                .unwrap_or(&current)
                .executable
                .clone();
            if current_exe != executor {
                return Ok(Dispatch::Handoff {
                    executable: executor,
                    root_id: current.root_id,
                });
            }
            Ok(Dispatch::Local {
                current,
                pending: pending.map(Box::new),
            })
        }
        store::Handoff::Newer { active, pending } => {
            if active.root_id != root_id {
                return Err("deployment root identity differs".into());
            }
            if active.admission != Admission::Active {
                return Ok(Dispatch::Skip);
            }
            let executor = pending
                .as_ref()
                .map(|pending| &pending.executable)
                .unwrap_or(&active.executable)
                .clone();
            if current_exe == executor {
                return Err("deployment schema is newer than its selected executor".into());
            }
            Ok(Dispatch::Handoff {
                executable: executor,
                root_id: active.root_id,
            })
        }
    }
}

#[derive(Args)]
pub(crate) struct Reconcile {
    #[arg(long)]
    root_id: RootId,
    #[arg(long, hide = true)]
    finish: bool,
}

async fn finish(
    executable: &Path,
    root_id: String,
    result: Result<(), HostError>,
) -> Result<(), HostError> {
    match (result, run_finish(executable, root_id).await) {
        (Err(update), Err(cleanup)) => Err(format!("{update}; cleanup failed: {cleanup}").into()),
        (result, cleanup) => result.and(cleanup),
    }
}

async fn run_finish(executable: &Path, root_id: String) -> Result<(), HostError> {
    let args = [
        "host".into(),
        "auto-update".into(),
        "--root-id".into(),
        root_id,
        "--finish".into(),
    ];
    #[cfg(not(target_os = "macos"))]
    return execute(executable, &args).await;
    #[cfg(target_os = "macos")]
    {
        // launchd bootout terminates the job's process group. Do not inherit
        // the observer's pipes or its group when handing off removal.
        tokio::process::Command::new(executable)
            .args(args)
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(())
    }
}

impl Reconcile {
    pub async fn run(self) -> Result<(), HostError> {
        crate::operation::check()?;
        let directory = directory(&self.root_id.0)?;
        let current_exe = std::env::current_exe()?.canonicalize()?;
        if self.finish {
            let lease = Arc::new(FileLease::acquire(&directory.join("executor.lock"))?);
            let store::Handoff::Current(store::Installation::Installed(active)) =
                store::read_handoff(&directory).await?
            else {
                return Ok(());
            };
            active.validate_record(&directory)?;
            if active.root_id != self.root_id.0
                || active.admission != Admission::Active
                || active.executable != current_exe
                || read(&directory).await?.enabled()
                || query::pending(&directory, &active).await?.is_some()
            {
                return Ok(());
            }
            return service::finish_update(active, lease).await;
        }
        let (current, pending) = match resolve_dispatch_with(
            &directory,
            &self.root_id.0,
            &current_exe,
            store::MIGRATIONS,
        )
        .await?
        {
            Dispatch::Skip => return Ok(()),
            Dispatch::Handoff {
                executable,
                root_id,
            } => {
                return execute(
                    &executable,
                    &[
                        "host".into(),
                        "auto-update".into(),
                        "--root-id".into(),
                        root_id,
                    ],
                )
                .await;
            }
            Dispatch::Local { current, pending } => (current, pending.map(|p| *p)),
        };
        let executor = current_exe;
        let lease = Arc::new(FileLease::acquire(&directory.join("executor.lock"))?);
        let previous = read(&directory).await?;
        if !previous.enabled() {
            if pending.is_some() {
                return Ok(());
            }
            drop(lease);
            return finish(&current.executable, current.root_id, Ok(())).await;
        }
        if previous.next_check_ms > now_ms()? {
            return Ok(());
        }
        let mut claim = previous.clone();
        claim.next_check_ms = now_ms()? + 10 * 60 * 1000;
        claim.last_error = None;
        write(&directory, lease.clone(), &current, &previous, &claim).await?;
        drop(lease);
        // Neither the executor nor Root is held across any network request.
        let result = perform(&current, pending, &claim).await;
        let lease = Arc::new(FileLease::acquire(&directory.join("executor.lock"))?);
        let (active, pending) =
            match resolve_dispatch_with(&directory, &self.root_id.0, &executor, store::MIGRATIONS)
                .await?
            {
                Dispatch::Handoff {
                    executable,
                    root_id,
                } if claim.policy == Policy::Manual => {
                    drop(lease);
                    return finish(&executable, root_id, result).await;
                }
                Dispatch::Local { current, pending } if current.executable == executor => {
                    (current, pending)
                }
                _ => return result,
            };
        let previous = read(&directory).await?;
        if !previous.enabled() {
            drop(lease);
            return finish(&active.executable, active.root_id, result).await;
        }
        if active.deployment_id != current.deployment_id || previous != claim {
            return result;
        }
        let mut next = previous.clone();
        match &result {
            Ok(()) => {
                if previous.intent.is_none() && pending.is_none() {
                    next.next_check_ms = now_ms()? + 60 * 60 * 1000;
                }
            }
            Err(error) => {
                next.last_error = Some(error.to_string().chars().take(2048).collect());
                if next.intent.is_some() {
                    next = Record {
                        last_error: next.last_error,
                        next_check_ms: next.next_check_ms,
                        ..previous.change(previous.policy, None)?
                    };
                }
            }
        }
        write(&directory, lease, &active, &previous, &next).await?;
        if !next.enabled() {
            return finish(&active.executable, active.root_id, result).await;
        }
        result
    }
}

async fn perform(
    current: &Deployment,
    pending: Option<super::super::updates::Pending>,
    claim: &Record,
) -> Result<(), HostError> {
    if let Some(target) = pending {
        // A frozen intent wins over channel changes and failed download retries.
        execute(
            &target.deployment.executable,
            &deployment::Expected::from_deployment(current, claim.revision)
                .arguments(Action::Reconcile),
        )
        .await?;
        return Ok(());
    }
    let args =
        deployment::Expected::from_deployment(current, claim.revision).arguments(Action::Update);
    match &claim.intent {
        Some(Intent::Requested { update, .. }) => {
            deployment::remote_update::execute(update, &args).await
        }
        Some(Intent::Waiting { sha256, .. }) => {
            let directory = directory(&current.root_id)?;
            let mut staged = current.clone();
            staged.sha256 = sha256.clone();
            staged.executable = deployment::package::path(&directory, sha256);
            staged.validate_record(&directory)?;
            execute(&staged.executable, &args).await
        }
        None if claim.policy == Policy::SignedNightly => {
            let Some(update) =
                deployment::remote_update::check(&maka_updater::BuildInfo::current()).await?
            else {
                return Ok(());
            };
            deployment::remote_update::execute(&update, &args).await
        }
        None => {
            let version = distribution::nightly_version().await?;
            let artifact = distribution::fetch(version).await?;
            execute(&artifact.executable, &args).await
        }
    }
}

async fn diagnostics(stderr: tokio::process::ChildStderr) -> std::io::Result<Vec<u8>> {
    const LIMIT: usize = 8192;
    let mut reader = BufReader::new(stderr);
    let mut detail = Vec::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        if (&mut reader)
            .take(LIMIT as u64)
            .read_until(b'\n', &mut line)
            .await?
            == 0
        {
            return Ok(detail);
        }
        if line.starts_with(b"MAKA_HOST_PROGRESS ") && line.ends_with(b"\n") {
            tokio::task::spawn_blocking(move || {
                use std::io::Write;
                if let Err(error) = std::io::stderr().lock().write_all(&line)
                    && error.kind() != std::io::ErrorKind::BrokenPipe
                {
                    return Err(error);
                }
                Ok(())
            })
            .await??;
            line = Vec::new();
        } else {
            detail.extend_from_slice(&line[..line.len().min(LIMIT - detail.len())]);
        }
    }
}

pub(in crate::deployment) async fn execute(
    executable: &Path,
    args: &[String],
) -> Result<(), HostError> {
    let mut command = tokio::process::Command::new(executable);
    crate::operation::check()?;
    let remaining = crate::operation::remaining(std::time::Duration::from_millis(
        crate::operation::UPDATE_TIMEOUT_MS,
    ));
    command
        .args(args)
        .args(["--timeout-ms", &remaining.as_millis().max(1).to_string()])
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(false);
    #[cfg(windows)]
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    let mut child = command.spawn()?;
    let stderr = child.stderr.take().expect("piped stderr");
    let (status, detail) = tokio::time::timeout(remaining, async {
        tokio::try_join!(child.wait(), diagnostics(stderr))
    })
    .await
    .map_err(
        |_| "update executor outcome is unconfirmed; query deployment status before recovery",
    )??;
    if !status.success() {
        let detail = String::from_utf8_lossy(&detail);
        let mut message = format!("native update executor failed: {status}");
        if !detail.trim().is_empty() {
            message.push_str(": ");
            message.push_str(detail.trim());
        }
        return Err(message.into());
    }
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn executor_drains_large_stderr_but_reports_only_a_bounded_diagnostic() {
    let temp = tempfile::tempdir().unwrap();
    #[cfg(windows)]
    let (shell, args, script, body) = (
        "cmd.exe",
        vec!["/d".into(), "/c".into()],
        "failure.cmd",
        "@echo off\r\necho MAKA_HOST_PROGRESS {} 1>&2\r\necho Host has active tasks 1>&2\r\nfor /L %%i in (1,1,4096) do echo 01234567890123456789012345678901 1>&2\r\nexit /b 1",
    );
    #[cfg(unix)]
    let (shell, args, script, body) = (
        "/bin/sh",
        Vec::new(),
        "failure.sh",
        "echo 'MAKA_HOST_PROGRESS {}' >&2; echo 'Host has active tasks' >&2; printf '%131072s' x >&2; exit 1",
    );
    let path = temp.path().join(script);
    std::fs::write(&path, body).unwrap();
    let mut args = args;
    args.push(path.to_str().unwrap().into());
    let error = execute(Path::new(shell), &args)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("Host has active tasks"), "{error}");
    assert!(!error.contains("MAKA_HOST_PROGRESS"));
    assert!(error.len() < 8400);
}

#[derive(Args)]
pub(crate) struct Upgrade {
    #[command(flatten)]
    expected: deployment::Expected,
    /// Exact native package version. Omit to resolve nightly once.
    #[arg(long)]
    version: Option<Version>,
}

impl Upgrade {
    pub async fn run(self) -> Result<(), HostError> {
        crate::operation::check()?;
        let version = match self.version {
            Some(version) => version,
            None => distribution::nightly_version().await?,
        };
        let artifact = distribution::fetch(version).await?;
        // The selected distribution writes its own configuration and stages the
        // correct Windows console/service executable; arbitrary --source is absent.
        execute(
            &artifact.executable,
            &self.expected.arguments(Action::Update),
        )
        .await
    }
}
