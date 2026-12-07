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

use super::{Config, capture_kde, gnome, is_kde};
use crate::Error;
use std::{
    io,
    process::Stdio,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
    sync::watch,
};

const TTL: Duration = Duration::from_secs(1);
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
// The desktop selector is fixed by the Host's startup environment. The proxy
// variables themselves still take precedence and are captured by Policy.
static KDE: LazyLock<bool> =
    LazyLock::new(|| is_kde(std::env::var_os("XDG_CURRENT_DESKTOP").as_deref()));
static CACHE: LazyLock<Arc<Cache>> = LazyLock::new(Arc::default);

type Snapshot = Option<Arc<Config>>;
type ProbeResult = Result<Snapshot, ProbeError>;

#[derive(Clone, Debug)]
enum ProbeError {
    InvalidProxy,
    Discovery(Arc<io::Error>),
}

impl From<io::Error> for ProbeError {
    fn from(error: io::Error) -> Self {
        Self::Discovery(error.into())
    }
}

impl From<ProbeError> for Error {
    fn from(error: ProbeError) -> Self {
        match error {
            ProbeError::InvalidProxy => Self::InvalidProxy,
            ProbeError::Discovery(error) => Self::ProxyDiscovery(error),
        }
    }
}

pub(in crate::policy::system) async fn capture() -> Result<Snapshot, Error> {
    if *KDE {
        return Ok(tokio::task::spawn_blocking(capture_kde)
            .await
            .map_err(super::super::discovery_task_error)?
            .map(Arc::new));
    }
    CACHE
        .capture(Instant::now, || probe_command(Command::new("gsettings")))
        .await
        .map_err(Error::from)
}

#[derive(Default)]
struct Cache(Mutex<Option<State>>);

enum State {
    Loading(watch::Receiver<Option<ProbeResult>>),
    Ready { snapshot: Snapshot, at: Instant },
}

impl Cache {
    async fn capture<F>(
        self: &Arc<Self>,
        now: impl Fn() -> Instant + Send + 'static,
        load: impl FnOnce() -> F + Send + 'static,
    ) -> ProbeResult
    where
        F: Future<Output = ProbeResult> + Send + 'static,
    {
        let mut receiver = {
            let mut current = self.0.lock().expect("proxy discovery lock");
            match current.as_ref() {
                Some(State::Ready { snapshot, at }) if now().duration_since(*at) < TTL => {
                    return Ok(snapshot.clone());
                }
                Some(State::Loading(receiver)) if receiver.has_changed().is_ok() => {
                    receiver.clone()
                }
                _ => {
                    let (sender, receiver) = watch::channel(None);
                    *current = Some(State::Loading(receiver.clone()));
                    let cache = self.clone();
                    // The refresh settles Loading even if every caller leaves.
                    // A live sender prevents a competing refresh.
                    tokio::spawn(async move {
                        let result = load().await;
                        let at = now();
                        *cache.0.lock().expect("proxy discovery lock") =
                            result.as_ref().ok().map(|snapshot| State::Ready {
                                snapshot: snapshot.clone(),
                                at,
                            });
                        sender.send_replace(Some(result));
                    });
                    receiver
                }
            }
        };
        receiver
            .wait_for(Option::is_some)
            .await
            .map_err(|_| io::Error::other("system proxy refresh was interrupted"))?
            .as_ref()
            .expect("a finished refresh has a result")
            .clone()
    }
}

async fn probe_command(mut command: Command) -> ProbeResult {
    let spawned = tokio::task::spawn_blocking(move || {
        // Inherit the Host environment and cwd so std can use posix_spawnp.
        command
            .args(["list-recursively", "org.gnome.system.proxy"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
    })
    .await
    .map_err(io::Error::other)?;
    let mut child = match spawned {
        Ok(child) => child,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
            ) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    };
    match read_probe(&mut child).await? {
        Some(bytes) => gnome(&String::from_utf8_lossy(&bytes))
            .map(|config| config.map(Arc::new))
            .map_err(|_| ProbeError::InvalidProxy),
        None => Ok(None),
    }
}

async fn read_probe(child: &mut Child) -> io::Result<Option<Vec<u8>>> {
    let mut stdout = child.stdout.take().expect("gsettings stdout is piped");
    let mut bytes = Vec::new();
    let result = tokio::time::timeout(PROBE_TIMEOUT, async {
        let (_, status) = tokio::try_join!(stdout.read_to_end(&mut bytes), child.wait())?;
        Ok::<_, io::Error>(status)
    })
    .await
    .map_err(|error| io::Error::new(io::ErrorKind::TimedOut, error))
    .and_then(|result| result);
    match result {
        Ok(status) => Ok(status.success().then_some(bytes)),
        Err(error) => {
            // Kill and reap before reporting the probe failure.
            child.kill().await?;
            Err(error)
        }
    }
}
