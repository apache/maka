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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::{Policy, environment::Environment as ProxyEnvironment, system::System};
    use std::{
        hash::{DefaultHasher, Hash, Hasher},
        sync::atomic::{AtomicUsize, Ordering},
    };
    use tokio::sync::oneshot;

    fn now() -> Instant {
        tokio::time::Instant::now().into_std()
    }

    fn policy(value: Snapshot) -> Policy {
        Policy::captured(
            ProxyEnvironment::capture(|_| Err(std::env::VarError::NotPresent)).unwrap(),
            value.map(System),
        )
    }

    fn snapshot(host: &str) -> Snapshot {
        let listing = format!(
            "org.gnome.system.proxy mode 'manual'\norg.gnome.system.proxy.http host '{host}'\norg.gnome.system.proxy.http port 8080"
        );
        gnome(&listing).unwrap().map(Arc::new)
    }

    #[tokio::test(start_paused = true)]
    async fn one_refresh_for_128_waiters_and_negative_result_cached_until_expiry() {
        let cache = Arc::new(Cache::default());
        let calls = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new(tokio::sync::Notify::new());
        let batch = tokio::spawn({
            let cache = cache.clone();
            let calls = calls.clone();
            let gate = gate.clone();
            async move {
                futures_util::future::join_all((0..128).map(|_| {
                    cache.capture(now, {
                        let calls = calls.clone();
                        let gate = gate.clone();
                        move || async move {
                            calls.fetch_add(1, Ordering::Relaxed);
                            gate.notified().await;
                            Ok(None)
                        }
                    })
                }))
                .await
            }
        });
        tokio::task::yield_now().await;
        // Time spent probing doesn't eat into the TTL.
        tokio::time::advance(TTL).await;
        gate.notify_one();
        assert!(
            tokio::time::timeout(TTL, batch)
                .await
                .unwrap()
                .unwrap()
                .into_iter()
                .all(|r| r.unwrap().is_none())
        );
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        tokio::time::advance(TTL / 2).await;
        assert!(
            cache
                .capture(now, || async { panic!("negative result should be cached") })
                .await
                .unwrap()
                .is_none()
        );
        tokio::time::advance(TTL / 2).await;
        let updated = cache
            .capture(now, || async { Ok(snapshot("new.example")) })
            .await
            .unwrap();
        assert!(
            policy(updated)
                .proxy_for("http", "remote.example", 80)
                .is_some()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn refreshing_equal_values_preserves_policy_identity() {
        fn hash(policy: &Policy) -> u64 {
            let mut hasher = DefaultHasher::new();
            policy.hash(&mut hasher);
            hasher.finish()
        }
        let cache = Arc::new(Cache::default());
        let first = policy(
            cache
                .capture(now, || async { Ok(snapshot("one.example")) })
                .await
                .unwrap(),
        );
        tokio::time::advance(TTL).await;
        let same = policy(
            cache
                .capture(now, || async { Ok(snapshot("one.example")) })
                .await
                .unwrap(),
        );
        assert!(first == same);
        assert_eq!(hash(&first), hash(&same));

        tokio::time::advance(TTL).await;
        let changed = policy(
            cache
                .capture(now, || async { Ok(snapshot("two.example")) })
                .await
                .unwrap(),
        );
        assert!(first != changed);
        assert!(policy(None) != Policy::default());
    }

    #[tokio::test(start_paused = true)]
    async fn callers_can_cancel_without_losing_refresh_and_failed_refresh_is_not_cached() {
        let cache = Arc::new(Cache::default());
        cache
            .capture(now, || async { Ok(snapshot("old.example")) })
            .await
            .unwrap();
        tokio::time::advance(TTL).await;

        let (fail, wait) = oneshot::channel();
        {
            let mut first = std::pin::pin!(cache.capture(now, || async move {
                wait.await.unwrap();
                Err(ProbeError::InvalidProxy)
            }));
            assert!(futures_util::poll!(&mut first).is_pending());
            let mut waiter =
                std::pin::pin!(cache.capture(now, || async { panic!("duplicate refresh") }));
            assert!(futures_util::poll!(&mut waiter).is_pending());
        }
        let mut still_waiting = std::pin::pin!(cache.capture(now, || async {
            panic!("cancelled callers must not cancel the refresh")
        }));
        assert!(futures_util::poll!(&mut still_waiting).is_pending());
        fail.send(()).unwrap();
        assert!(matches!(still_waiting.await, Err(ProbeError::InvalidProxy)));

        let replacement = cache
            .capture(now, || async { Ok(snapshot("new.example")) })
            .await
            .unwrap();
        assert!(policy(replacement) == policy(snapshot("new.example")));
    }

    #[test]
    fn lost_refresh_owner_does_not_strand_the_cache() {
        let cache = Arc::new(Cache::default());
        let runtime = || {
            tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .unwrap()
        };
        let first = runtime();
        first.block_on(async {
            let mut capture = std::pin::pin!(cache.capture(now, std::future::pending));
            assert!(futures_util::poll!(&mut capture).is_pending());
        });
        drop(first);
        runtime().block_on(async {
            let result = cache.capture(now, || async { Ok(None) }).await.unwrap();
            assert!(result.is_none());
        });
    }

    #[tokio::test]
    async fn unavailable_helper_is_a_negative_observation() {
        assert!(probe_command(Command::new("")).await.unwrap().is_none());
        assert!(
            probe_command(Command::new("/dev/null"))
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn timed_out_probe_kills_and_waits_for_the_child() {
        use std::os::unix::process::ExitStatusExt;
        let mut child = Command::new("/bin/sleep")
            .arg("60")
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        assert_eq!(
            read_probe(&mut child).await.unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        assert!(child.try_wait().unwrap().unwrap().signal().is_some());
    }
}
