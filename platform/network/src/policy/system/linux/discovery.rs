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
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    io,
    process::Stdio,
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
    sync::watch,
    time::Instant,
};

const TTL: Duration = Duration::from_secs(1);
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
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

type Environment = Vec<(OsString, OsString)>;

#[derive(PartialEq, Eq)]
struct Context {
    // Cache only the variables used to select the desktop, data, settings,
    // backend, or executable. In particular, don't retain unrelated tokens.
    env: BTreeMap<OsString, OsString>,
    identity: [libc::uid_t; 4],
}

impl Context {
    fn capture(env: &[(OsString, OsString)]) -> Self {
        // SAFETY: these credential queries have no preconditions.
        let identity = unsafe {
            [
                libc::getuid(),
                libc::geteuid(),
                libc::getgid(),
                libc::getegid(),
            ]
        };
        Self {
            env: env
                .iter()
                .filter(|(name, _)| selects_gnome(name))
                .cloned()
                .collect(),
            identity,
        }
    }
}

fn selects_gnome(name: &OsStr) -> bool {
    let name = name.as_encoded_bytes();
    matches!(
        name,
        b"HOME"
            | b"PATH"
            | b"USER"
            | b"LOGNAME"
            | b"LANG"
            | b"LANGUAGE"
            | b"LOCPATH"
            | b"TMPDIR"
            | b"TMP"
            | b"TEMP"
    ) || [
        b"XDG_".as_slice(),
        b"DBUS_",
        b"DCONF_",
        b"GSETTINGS_",
        b"GIO_",
        b"G_",
        b"LD_",
        b"LC_",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
}

pub(in crate::policy::system) async fn capture() -> Result<Snapshot, Error> {
    if is_kde(std::env::var_os("XDG_CURRENT_DESKTOP").as_deref()) {
        return Ok(tokio::task::spawn_blocking(capture_kde)
            .await
            .map_err(super::super::discovery_task_error)?
            .map(Arc::new));
    }
    let env: Environment = std::env::vars_os().collect();
    let key = Context::capture(&env);
    CACHE
        .capture(key, move || probe(env))
        .await
        .map_err(Error::from)
}

#[derive(Default)]
struct Cache(Mutex<Option<Entry>>);

struct Entry {
    key: Context,
    state: State,
}

enum State {
    Loading(watch::Receiver<Option<ProbeResult>>),
    Ready { snapshot: Snapshot, at: Instant },
}

impl Cache {
    async fn capture<F>(
        self: &Arc<Self>,
        key: Context,
        load: impl FnOnce() -> F + Send + 'static,
    ) -> ProbeResult
    where
        F: Future<Output = ProbeResult> + Send + 'static,
    {
        let mut receiver = {
            let mut current = self.0.lock().expect("proxy discovery lock");
            match current.as_ref().filter(|entry| entry.key == key) {
                Some(Entry {
                    state: State::Ready { snapshot, at },
                    ..
                }) if at.elapsed() < TTL => {
                    return Ok(snapshot.clone());
                }
                Some(Entry {
                    state: State::Loading(receiver),
                    ..
                }) if receiver.has_changed().is_ok() => {
                    drop(load);
                    receiver.clone()
                }
                _ => {
                    let (sender, receiver) = watch::channel(None);
                    *current = Some(Entry {
                        key,
                        state: State::Loading(receiver.clone()),
                    });
                    let cache = self.clone();
                    let flight = receiver.clone();
                    // The refresh is owned by the cache, not by its first caller.
                    tokio::spawn(async move {
                        let result = load().await;
                        let at = Instant::now();
                        {
                            let mut current = cache.0.lock().expect("proxy discovery lock");
                            if let Some(entry) = current.as_mut()
                                && matches!(&entry.state, State::Loading(active) if active.same_channel(&flight))
                            {
                                if let Ok(snapshot) = &result {
                                    entry.state = State::Ready {
                                        snapshot: snapshot.clone(),
                                        at,
                                    };
                                } else {
                                    *current = None;
                                }
                            }
                        }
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

async fn probe(env: Environment) -> ProbeResult {
    let spawned = tokio::task::spawn_blocking(move || {
        // The Host never changes its process cwd. Inherit it for relative
        // selectors instead of reopening a pathname (which may be gone).
        Command::new("gsettings")
            .args(["list-recursively", "org.gnome.system.proxy"])
            .env_clear()
            .envs(env)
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
            // Do not allow a new probe to start while this child is still live.
            let killed = child.start_kill();
            child.wait().await?;
            killed?;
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

    fn key(value: Option<&str>) -> Context {
        let env = value
            .map(|value| (OsString::from("GSETTINGS_BACKEND"), OsString::from(value)))
            .into_iter()
            .collect::<Vec<_>>();
        Context::capture(&env)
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
                    cache.capture(key(None), {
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
                .capture(key(None), || async {
                    panic!("negative result should be cached")
                })
                .await
                .unwrap()
                .is_none()
        );
        tokio::time::advance(TTL / 2).await;
        let updated = cache
            .capture(key(None), || async { Ok(snapshot("new.example")) })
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
                .capture(key(None), || async { Ok(snapshot("one.example")) })
                .await
                .unwrap(),
        );
        tokio::time::advance(TTL).await;
        let same = policy(
            cache
                .capture(key(None), || async { Ok(snapshot("one.example")) })
                .await
                .unwrap(),
        );
        assert!(first == same);
        assert_eq!(hash(&first), hash(&same));

        tokio::time::advance(TTL).await;
        let changed = policy(
            cache
                .capture(key(None), || async { Ok(snapshot("two.example")) })
                .await
                .unwrap(),
        );
        assert!(first != changed);
        assert!(policy(None) != Policy::default());
    }

    #[tokio::test(start_paused = true)]
    async fn older_environment_cannot_overwrite_current_snapshot() {
        let cache = Arc::new(Cache::default());
        let (allow_old_result, wait) = oneshot::channel();
        let stale = cache.capture(key(None), || async move {
            wait.await.unwrap();
            Ok(snapshot("old.example"))
        });
        let mut stale = std::pin::pin!(stale);
        assert!(futures_util::poll!(&mut stale).is_pending());

        let current = cache
            .capture(key(Some("")), || async { Ok(snapshot("current.example")) })
            .await
            .unwrap();
        allow_old_result.send(()).unwrap();
        let old = stale.await.unwrap();
        assert!(policy(old) != policy(current.clone()));
        let retained = cache
            .capture(key(Some("")), || async {
                panic!("old completion replaced current snapshot")
            })
            .await
            .unwrap();
        assert!(policy(current) == policy(retained));
    }

    #[tokio::test(start_paused = true)]
    async fn callers_can_cancel_without_losing_refresh_and_failed_refresh_is_not_cached() {
        let cache = Arc::new(Cache::default());
        cache
            .capture(key(None), || async { Ok(snapshot("old.example")) })
            .await
            .unwrap();
        tokio::time::advance(TTL).await;

        let (fail, wait) = oneshot::channel();
        {
            let mut first = std::pin::pin!(cache.capture(key(None), || async move {
                wait.await.unwrap();
                Err(ProbeError::InvalidProxy)
            }));
            assert!(futures_util::poll!(&mut first).is_pending());
            let mut waiter =
                std::pin::pin!(cache.capture(key(None), || async { panic!("duplicate refresh") }));
            assert!(futures_util::poll!(&mut waiter).is_pending());
        }
        let mut still_waiting = std::pin::pin!(cache.capture(key(None), || async {
            panic!("cancelled callers must not cancel the refresh")
        }));
        assert!(futures_util::poll!(&mut still_waiting).is_pending());
        fail.send(()).unwrap();
        assert!(matches!(still_waiting.await, Err(ProbeError::InvalidProxy)));

        let replacement = cache
            .capture(key(None), || async { Ok(snapshot("new.example")) })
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
            let mut capture = std::pin::pin!(cache.capture(key(None), std::future::pending));
            assert!(futures_util::poll!(&mut capture).is_pending());
        });
        drop(first);
        runtime().block_on(async {
            let result = cache
                .capture(key(None), || async { Ok(None) })
                .await
                .unwrap();
            assert!(result.is_none());
        });
    }

    #[tokio::test]
    async fn unavailable_helper_is_a_negative_observation() {
        let dir = tempfile::tempdir().unwrap();
        let env = vec![("PATH".into(), dir.path().as_os_str().to_owned())];
        assert!(probe(env.clone()).await.unwrap().is_none());
        std::fs::write(dir.path().join("gsettings"), "#!/bin/sh\nexit 0\n").unwrap();
        assert!(probe(env).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn gnome_settings_are_discoverable_from_deleted_cwd() {
        use std::os::unix::fs::PermissionsExt as _;
        const REMOVE_CWD: &str = "MAKA_TEST_GNOME_PROXY_REMOVE_CWD";
        if let Some(path) = std::env::var_os(REMOVE_CWD) {
            std::fs::remove_dir(path).unwrap();
            assert!(std::env::current_dir().is_err());
            let settings =
                maka_agent_facts::configuration::policy::RuntimePolicy::default().network_proxy;
            let policy = Policy::capture_from_host_settings(&settings, None)
                .await
                .unwrap();
            assert_eq!(
                policy
                    .proxy_for("http", "remote.example", 80)
                    .unwrap()
                    .as_str(),
                "http://local-test-proxy.example:8080/",
            );
            println!("verified inherited cwd");
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("cwd");
        std::fs::create_dir(&cwd).unwrap();
        let script = dir.path().join("gsettings");
        std::fs::write(
            &script,
            concat!(
                "#!/bin/sh\nprintf '%s\\n' ",
                "\"org.gnome.system.proxy mode 'manual'\" ",
                "\"org.gnome.system.proxy.http host 'local-test-proxy.example'\" ",
                "\"org.gnome.system.proxy.http port 8080\"\n",
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();

        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "policy::system::linux::discovery::tests::gnome_settings_are_discoverable_from_deleted_cwd", "--nocapture"])
            .env_clear()
            .env("PATH", dir.path())
            .env(REMOVE_CWD, &cwd)
            .current_dir(&cwd)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("verified inherited cwd"),
            "{stdout}"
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
        assert_eq!(
            child.try_wait().unwrap().unwrap().signal(),
            Some(libc::SIGKILL)
        );
    }
}
