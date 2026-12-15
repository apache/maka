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

use super::ServerUp;
use crate::deployment::remote_update;
use maka_host_runtime::HostError;
use maka_remote_transport::maka_server::{ApplyServerUpdate, CommitServerUpdate, ServerUpdates};
use maka_updater::{BuildInfo, Channel, StagedUpdate};
use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
};
use tokio::sync::{mpsc, oneshot};

pub(super) async fn configure(
    options: &ServerUp,
) -> Result<(ServerUpdates, mpsc::Receiver<Handoff>), HostError> {
    let (sender, receiver) = mpsc::channel(1);
    let build = BuildInfo::current();
    if build.channel == Channel::Dev {
        return Ok((ServerUpdates::Development, receiver));
    }
    let apply = if options.root.is_some() {
        Err("Stop the local Host and restart Maka Server without --with-host --root before updating.".into())
    } else if [
        options.http,
        options.https,
        options.api_http,
        options.api_https,
        options.quic,
    ]
    .into_iter()
    .flatten()
    .any(|addr| addr.port() == 0)
    {
        Err("Use fixed listener ports to reconnect after a Server update.".into())
    } else if build.public_key.is_none() {
        Err("This build has no signed update channel.".into())
    } else {
        let paths = [
            Some(options.state_dir.clone()),
            options.tls_cert.clone(),
            options.tls_key.clone(),
        ];
        tokio::task::spawn_blocking(move || installer(paths, sender))
            .await?
            .map_err(|error| error.to_string())
    };
    Ok((
        ServerUpdates::Standalone {
            check: || {
                Box::pin(async {
                    Ok(remote_update::check(&BuildInfo::current())
                        .await?
                        .map(|update| update.version))
                })
            },
            apply,
        },
        receiver,
    ))
}

fn installer(
    paths: [Option<PathBuf>; 3],
    sender: mpsc::Sender<Handoff>,
) -> Result<ApplyServerUpdate, HostError> {
    let exe = env::current_exe()?.canonicalize()?;
    let installation = maka_updater::installation_for_executable(&exe)?;
    if !installation.can_install() {
        return Err("Maka installation is not writable; update manually.".into());
    }
    dedicated_installation(installation.root())?;
    let root = installation.root().to_owned();
    Ok(Box::new(move |version| {
        let sender = sender.clone();
        let paths = paths.clone();
        let root = root.clone();
        let installation = installation.clone();
        Box::pin(async move {
            let temp = tokio::task::spawn_blocking(tempfile::tempdir).await??;
            let available = remote_update::check(&BuildInfo::current())
                .await?
                .filter(|update| update.version == version)
                .ok_or("Maka Server update changed; check again")?;
            let archive = maka_updater::download(&available, temp.path(), |_| {}).await?;
            let staged = maka_updater::stage(installation, archive).await;
            tokio::task::spawn_blocking(move || temp.close()).await??;
            let staged = staged?;
            let cwd = tokio::task::spawn_blocking(move || {
                let cwd = env::current_dir()?;
                protect_installation(&root, &paths, &cwd)?;
                dedicated_installation(&root)?;
                Ok::<_, HostError>(cwd)
            })
            .await??;
            Ok(Box::pin(async move {
                let (reply, result) = oneshot::channel();
                sender
                    .send(Handoff { staged, cwd, reply })
                    .await
                    .map_err(|_| "Maka Server stopped before update")?;
                result.await?
            }) as CommitServerUpdate)
        })
    }))
}

#[cfg(target_os = "macos")]
fn dedicated_installation(root: &Path) -> Result<(), HostError> {
    if !Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict", "--deep"])
        .arg(root)
        .status()?
        .success()
    {
        return Err("Server updates require an intact signed Maka.app bundle.".into());
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn dedicated_installation(root: &Path) -> Result<(), HostError> {
    #[cfg(windows)]
    let binaries = [
        "maka.exe",
        "maka-desktop-shell.exe",
        "maka-python-worker.exe",
        "maka-service.exe",
    ];
    #[cfg(not(windows))]
    let binaries = ["maka", "maka-desktop-shell", "maka-python-worker"];
    if !binaries.iter().all(|name| root.join(name).is_file()) {
        return Err("Server updates require the complete Maka distribution.".into());
    }
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let packaged = binaries.contains(&name.as_ref())
            || matches!(
                name.as_ref(),
                "LICENSE" | "NOTICE" | "DISCLAIMER" | "THIRD_PARTY_NOTICES.txt"
            )
            || (!cfg!(windows) && matches!(name.as_ref(), "maka.png" | "install.sh"))
            || (cfg!(windows)
                && (matches!(
                    name.as_ref(),
                    "unins000.exe" | "unins000.dat" | "unins000.msg"
                ) || name.starts_with(".nsh-updater-old-")));
        if !packaged || !entry.file_type()?.is_file() {
            return Err(
                "Server updates require a dedicated Maka installation without additional files."
                    .into(),
            );
        }
    }
    Ok(())
}

fn protect_installation(
    root: &Path,
    paths: &[Option<PathBuf>],
    cwd: &Path,
) -> Result<(), HostError> {
    let cwd = cwd.canonicalize()?;
    if cwd.starts_with(root) && cwd != root {
        return Err(
            "Start the Server outside the installation subdirectories before updating.".into(),
        );
    }
    for path in paths.iter().flatten() {
        if path.canonicalize()?.starts_with(root) || std::path::absolute(path)?.starts_with(root) {
            return Err(
                "Move --state-dir and TLS files outside the Maka installation before updating."
                    .into(),
            );
        }
    }
    Ok(())
}

pub(super) struct Handoff {
    staged: StagedUpdate,
    cwd: PathBuf,
    reply: oneshot::Sender<Result<(), HostError>>,
}

impl Handoff {
    pub(super) async fn install(self) -> Option<Command> {
        match maka_updater::finish(self.staged).await {
            Ok(executable) => {
                let _ = self.reply.send(Ok(()));
                let mut command = Command::new(executable);
                command.current_dir(self.cwd).args(env::args_os().skip(1));
                Some(command)
            }
            Err(error) => {
                log::error!("Maka Server update failed: {error}");
                let _ = self.reply.send(Err(error.into()));
                None
            }
        }
    }
}

pub(super) async fn restart(command: Command) -> Result<(), HostError> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let mut command = command;
        let error = command.exec();
        Err(format!("Maka Server updated but restart failed: {error}").into())
    }
    #[cfg(windows)]
    {
        const SUPERVISED: &str = "MAKA_SERVER_RELAUNCH_SUPPORTED";
        const RELAUNCH: i32 = 75;
        if env::var_os(SUPERVISED).is_some() {
            std::process::exit(RELAUNCH);
        }
        let mut child = tokio::process::Command::from(command);
        child.env(SUPERVISED, "1").kill_on_drop(true);
        loop {
            let status = child
                .status()
                .await
                .map_err(|error| format!("Maka Server updated but restart failed: {error}"))?;
            let code = status
                .code()
                .ok_or("Maka Server exited without an exit code")?;
            if code != RELAUNCH {
                std::process::exit(code);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn shared_bin_directories_are_not_replaceable() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["maka", "maka-desktop-shell", "maka-python-worker"] {
            std::fs::write(
                dir.path()
                    .join(format!("{name}{}", env::consts::EXE_SUFFIX)),
                b"fixture",
            )
            .unwrap();
        }
        #[cfg(windows)]
        std::fs::write(dir.path().join("maka-service.exe"), b"fixture").unwrap();
        dedicated_installation(dir.path()).unwrap();
        std::fs::write(dir.path().join("start-server.sh"), b"custom script").unwrap();
        assert!(dedicated_installation(dir.path()).is_err());
    }

    #[test]
    fn replacement_excludes_live_server_state() {
        let fixture = tempfile::tempdir().unwrap();
        let cwd = fixture.path().canonicalize().unwrap();
        let installation = cwd.join("Maka");
        std::fs::create_dir(&installation).unwrap();
        let tls = installation.join("server.pem");
        std::fs::write(&tls, b"fixture").unwrap();
        assert!(protect_installation(&installation, &[Some(tls)], &cwd).is_err());
        let paths = [Some(cwd.clone())];
        protect_installation(&installation, &paths, &cwd).unwrap();
    }
}
