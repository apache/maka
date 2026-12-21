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
    tokio::task::spawn_blocking(maka_updater::remove_stale_leftovers).await?;
    if build.public_key.is_none() {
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
    let installation = maka_updater::current_installation()?;
    if let Some(state) = &paths[0] {
        maka_event_log::root::prepare_directory(state)?;
    }
    protect_installation(installation.root(), &paths, &env::current_dir()?)?;
    installation.check_installable()?;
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

fn path_within(path: &Path, root: &Path) -> bool {
    match (
        maka_sandbox::policy_path_from_resolved(path),
        maka_sandbox::policy_path_from_resolved(root),
    ) {
        (Ok(path), Ok(root)) => maka_sandbox::path_within(&path, &root),
        _ => path.starts_with(root),
    }
}

fn path_eq(a: &Path, b: &Path) -> bool {
    match (
        maka_sandbox::policy_path_from_resolved(a),
        maka_sandbox::policy_path_from_resolved(b),
    ) {
        (Ok(a), Ok(b)) => maka_sandbox::compare_paths(&a, &b).is_eq(),
        _ => a == b,
    }
}

fn protect_installation(
    root: &Path,
    paths: &[Option<PathBuf>],
    cwd: &Path,
) -> Result<(), HostError> {
    let cwd = cwd.canonicalize()?;
    if path_within(&cwd, root) && !path_eq(&cwd, root) {
        return Err(
            "Start the Server outside the installation subdirectories before updating.".into(),
        );
    }
    for path in paths.iter().flatten() {
        let resolved = path.canonicalize()?;
        let absolute = std::path::absolute(path)?;
        if path_within(&resolved, root) || path_within(&absolute, root) {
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

    #[cfg(windows)]
    #[test]
    fn path_guard_matches_verbatim_root_against_non_verbatim_and_mixed_case_paths() {
        let root = Path::new(r"\\?\C:\Program Files\Maka");
        assert!(path_within(Path::new(r"C:\Program Files\Maka\state"), root));
        assert!(path_within(
            Path::new(r"c:\program files\maka\tls\server.pem"),
            root
        ));
        assert!(path_eq(Path::new(r"c:\program files\maka"), root));
        assert!(!path_within(
            Path::new(r"C:\Program Files\Maka-Other\state"),
            root
        ));
    }
}
