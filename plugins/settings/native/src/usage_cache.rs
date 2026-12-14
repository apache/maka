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

use maka_config::UsageFingerprint;
use serde_json::Value;
use std::{
    collections::HashMap,
    future::Future,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::watch, time::Instant};
use tokio_util::{
    sync::CancellationToken,
    task::{TaskTracker, task_tracker::TaskTrackerToken},
};

const SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) type UsageLimitsKey = (UsageFingerprint, maka_network::Policy);

type FlightResult = Result<Arc<Value>, String>;
type FlightRx = watch::Receiver<Option<FlightResult>>;

pub(crate) enum FlightOutcome {
    Cacheable { value: Value, ttl: Duration },
    Uncacheable(Value),
    Error(String),
}

struct CachedEntry<K> {
    key: K,
    value: Arc<Value>,
    expires_at: Instant,
    flight_id: u64,
}

struct InFlight<K> {
    id: u64,
    key: K,
    rx: FlightRx,
}

struct Slot<K> {
    cached: Option<CachedEntry<K>>,
    in_flight: Vec<InFlight<K>>,
}

impl<K> Default for Slot<K> {
    fn default() -> Self {
        Self {
            cached: None,
            in_flight: Vec::new(),
        }
    }
}

impl<K> Slot<K> {
    fn is_empty(&self) -> bool {
        self.cached.is_none() && self.in_flight.is_empty()
    }
}

struct State<K> {
    closed: bool,
    next_flight_id: u64,
    entries: HashMap<String, Slot<K>>,
}

impl<K> Default for State<K> {
    fn default() -> Self {
        Self {
            closed: false,
            next_flight_id: 0,
            entries: HashMap::new(),
        }
    }
}

struct FlightCleanup<K> {
    state: Arc<Mutex<State<K>>>,
    slot_id: String,
    flight_id: u64,
    settled: bool,
}

impl<K> Drop for FlightCleanup<K> {
    fn drop(&mut self) {
        if self.settled {
            return;
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = state.entries.get_mut(&self.slot_id) {
            slot.in_flight.retain(|f| f.id != self.flight_id);
            if slot.is_empty() {
                state.entries.remove(&self.slot_id);
            }
        }
    }
}

pub(crate) struct UsageLimitsCache<K = UsageLimitsKey> {
    state: Arc<Mutex<State<K>>>,
    tasks: TaskTracker,
    stop: CancellationToken,
}

impl<K> UsageLimitsCache<K> {
    pub(crate) fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(State::default())),
            tasks: TaskTracker::new(),
            stop: CancellationToken::new(),
        }
    }

    pub(crate) fn stop(&self) -> &CancellationToken {
        &self.stop
    }

    pub(crate) async fn close(&self) -> Result<(), String> {
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.closed = true;
            state.entries.clear();
        }
        self.stop.cancel();
        self.tasks.close();
        tokio::time::timeout(SHUTDOWN_DRAIN_TIMEOUT, self.tasks.wait())
            .await
            .map_err(|_| "settings_cleanup_unconfirmed".into())
    }
}

impl<K: PartialEq + Clone + Send + 'static> UsageLimitsCache<K> {
    pub(crate) async fn get_or_fetch<F, Fut>(
        &self,
        slot_id: &str,
        key: K,
        caller_cancellation: CancellationToken,
        fetch: F,
    ) -> FlightResult
    where
        F: FnOnce(CancellationToken) -> Fut,
        Fut: Future<Output = FlightOutcome> + Send + 'static,
    {
        let launch = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.closed {
                return Err("settings_store_unavailable".into());
            }
            if caller_cancellation.is_cancelled() {
                return Err("settings_usage_limits_cancelled".into());
            }
            let now = Instant::now();
            let existing = state.entries.get(slot_id).and_then(|slot| {
                if let Some(c) = &slot.cached
                    && c.key == key
                    && now < c.expires_at
                {
                    Some(Ok(c.value.clone()))
                } else {
                    slot.in_flight
                        .iter()
                        .find(|f| f.key == key)
                        .map(|f| Err(f.rx.clone()))
                }
            });
            match existing {
                Some(Ok(hit)) => return Ok(hit),
                Some(Err(rx)) => Err(rx),
                None => Ok(self.begin_flight(&mut state, slot_id, &key, now)),
            }
        };

        let (flight_id, tx, rx, task_token) = match launch {
            Ok(started) => started,
            Err(rx) => {
                drop(fetch);
                return wait_for_flight(rx, caller_cancellation).await;
            }
        };
        let state = self.state.clone();
        let slot_id = slot_id.to_owned();
        let cleanup = FlightCleanup {
            state: state.clone(),
            slot_id: slot_id.clone(),
            flight_id,
            settled: false,
        };
        let future = fetch(self.stop.child_token());
        tokio::spawn(async move {
            let _task_token = task_token;
            let mut cleanup = cleanup;
            let outcome = future.await;
            let result = settle_flight(&state, &slot_id, flight_id, key, outcome);
            cleanup.settled = true;
            let _ = tx.send(Some(result));
        });

        wait_for_flight(rx, caller_cancellation).await
    }

    fn begin_flight(
        &self,
        state: &mut State<K>,
        slot_id: &str,
        key: &K,
        now: Instant,
    ) -> (
        u64,
        watch::Sender<Option<FlightResult>>,
        FlightRx,
        TaskTrackerToken,
    ) {
        state.entries.retain(|_, s| {
            !s.in_flight.is_empty() || s.cached.as_ref().is_some_and(|e| now < e.expires_at)
        });
        state.next_flight_id += 1;
        let flight_id = state.next_flight_id;
        let (tx, rx) = watch::channel(None);
        // Acquire the tracker token while holding the state lock so close()
        // cannot observe an empty tracker before this task is registered.
        let task_token = self.tasks.token();
        state
            .entries
            .entry(slot_id.to_owned())
            .or_default()
            .in_flight
            .push(InFlight {
                id: flight_id,
                key: key.clone(),
                rx: rx.clone(),
            });
        (flight_id, tx, rx, task_token)
    }
}

fn settle_flight<K>(
    state: &Mutex<State<K>>,
    slot_id: &str,
    flight_id: u64,
    key: K,
    outcome: FlightOutcome,
) -> FlightResult {
    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
    if guard.closed {
        return Err("settings_store_unavailable".into());
    }
    let now = Instant::now();
    let (result, write_cache) = match outcome {
        FlightOutcome::Cacheable { value, ttl } => {
            let value = Arc::new(value);
            let entry = now
                .checked_add(ttl)
                .map(|expires_at| (value.clone(), expires_at));
            (Ok(value), entry)
        }
        FlightOutcome::Uncacheable(value) => (Ok(Arc::new(value)), None),
        FlightOutcome::Error(error) => (Err(error), None),
    };
    if let Some(slot) = guard.entries.get_mut(slot_id) {
        slot.in_flight.retain(|f| f.id != flight_id);
        if let Some((value, expires_at)) = write_cache {
            if slot
                .cached
                .as_ref()
                .is_none_or(|e| e.expires_at <= now || e.flight_id < flight_id)
            {
                slot.cached = Some(CachedEntry {
                    key,
                    value,
                    expires_at,
                    flight_id,
                });
            }
        } else if slot.cached.as_ref().is_some_and(|e| e.expires_at <= now) {
            slot.cached = None;
        }
        if slot.is_empty() {
            guard.entries.remove(slot_id);
        }
    }
    result
}

async fn wait_for_flight(mut rx: FlightRx, caller_cancellation: CancellationToken) -> FlightResult {
    tokio::select! {
        biased;
        _ = caller_cancellation.cancelled() => Err("settings_usage_limits_cancelled".into()),
        ready = rx.wait_for(Option::is_some) => ready
            .ok()
            .and_then(|value| value.clone())
            .unwrap_or_else(|| Err("settings_store_unavailable".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::task::noop_waker_ref;
    use serde_json::json;
    use std::pin::{Pin, pin};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Context, Poll};
    use tokio::time::{advance, timeout};

    const TTL_5M: Duration = Duration::from_secs(300);
    const DRAIN_5S: Duration = Duration::from_secs(5);
    const SEC: Duration = Duration::from_secs(1);

    #[derive(Clone)]
    struct Gate(watch::Sender<bool>);
    impl Gate {
        fn open(&self) {
            self.0.send_replace(true);
        }
        async fn wait(&self) {
            let _ = self.0.subscribe().wait_for(|v| *v).await;
        }
    }
    fn gate() -> (Gate, Gate) {
        (Gate(watch::channel(false).0), Gate(watch::channel(false).0))
    }

    fn poll_once<F: Future>(f: Pin<&mut F>) -> Poll<F::Output> {
        f.poll(&mut Context::from_waker(noop_waker_ref()))
    }

    async fn warm<K: PartialEq + Clone + Send + 'static>(
        c: &UsageLimitsCache<K>,
        slot: &str,
        key: K,
    ) -> FlightResult {
        let calls = Arc::new(AtomicUsize::new(0));
        let n = calls.clone();
        let res = c
            .get_or_fetch(slot, key, CancellationToken::new(), move |_| async move {
                n.fetch_add(1, Ordering::SeqCst);
                FlightOutcome::Error("unexpected".into())
            })
            .await;
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "expected cache hit for {slot}"
        );
        res
    }

    async fn timed<F: Future>(f: F) -> F::Output {
        timeout(Duration::from_secs(5), f).await.expect("timed out")
    }

    fn ready() -> FlightOutcome {
        FlightOutcome::Cacheable {
            value: json!({"kind": "ready"}),
            ttl: TTL_5M,
        }
    }

    async fn fetch<K: PartialEq + Clone + Send + 'static>(
        c: &UsageLimitsCache<K>,
        slot: &str,
        key: K,
        out: FlightOutcome,
    ) -> Arc<Value> {
        let tok = CancellationToken::new();
        c.get_or_fetch(slot, key, tok, move |_| async move { out })
            .await
            .unwrap()
    }

    async fn launch_gated<'a, K: PartialEq + Clone + Send + 'static>(
        c: &'a UsageLimitsCache<K>,
        slot: &'a str,
        key: K,
        wait_stop: bool,
        out: FlightOutcome,
    ) -> (Pin<Box<dyn Future<Output = FlightResult> + 'a>>, Gate) {
        let (st, rel) = gate();
        let (st1, rel1, tok) = (st.clone(), rel.clone(), CancellationToken::new());
        let mut fut = Box::pin(c.get_or_fetch(slot, key, tok, move |stop| async move {
            st1.open();
            if wait_stop {
                stop.cancelled().await;
            }
            rel1.wait().await;
            out
        }));
        assert!(poll_once(fut.as_mut()).is_pending());
        timed(st.wait()).await;
        (fut, rel)
    }

    #[tokio::test(start_paused = true)]
    async fn single_flight_and_ttl_expiry() {
        let cache = UsageLimitsCache::<u64>::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let (st, rel) = gate();
        let mut waiters = Vec::new();
        for _ in 0..8 {
            let (n, st, rel, tok) = (
                calls.clone(),
                st.clone(),
                rel.clone(),
                CancellationToken::new(),
            );
            let mut f = Box::pin(cache.get_or_fetch("c1", 1, tok, move |_| async move {
                n.fetch_add(1, Ordering::SeqCst);
                st.open();
                rel.wait().await;
                ready()
            }));
            assert!(poll_once(f.as_mut()).is_pending());
            waiters.push(f);
        }

        timed(st.wait()).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        rel.open();

        for w in waiters {
            let val = timed(w).await.unwrap();
            assert_eq!(val["kind"], "ready");
        }

        advance(TTL_5M - SEC).await;
        assert_eq!(warm(&cache, "c1", 1).await.unwrap()["kind"], "ready");
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        advance(SEC).await;
        let n = calls.clone();
        let refreshed = cache
            .get_or_fetch("c1", 1, CancellationToken::new(), move |_| async move {
                n.fetch_add(1, Ordering::SeqCst);
                FlightOutcome::Uncacheable(json!({"kind": "refreshed"}))
            })
            .await
            .unwrap();
        assert_eq!(refreshed["kind"], "refreshed");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn different_network_policy_isolates_cache_and_inflight() {
        use maka_agent_facts::configuration::policy::{NetworkProxy, ProxyProtocol};

        let direct = maka_network::Policy::default();
        let proxy = maka_network::Policy::from_settings(
            &NetworkProxy {
                enabled: true,
                protocol: ProxyProtocol::Http,
                host: "127.0.0.1".into(),
                port: 8080,
                auth_enabled: false,
                username: String::new(),
                bypass_list: Vec::new(),
                auto_bypass_domains: Vec::new(),
            },
            None,
        )
        .unwrap();
        assert!(direct != proxy);

        let cache = UsageLimitsCache::<(u64, maka_network::Policy)>::new();
        let route = |name: &str| FlightOutcome::Cacheable {
            value: json!({"route": name}),
            ttl: TTL_5M,
        };

        let (f_direct, rel_direct) =
            launch_gated(&cache, "c1", (1, direct.clone()), false, route("direct")).await;

        let calls = Arc::new(AtomicUsize::new(0));
        let n = calls.clone();
        let proxy_val = timed(cache.get_or_fetch(
            "c1",
            (1, proxy.clone()),
            CancellationToken::new(),
            move |_| async move {
                n.fetch_add(1, Ordering::SeqCst);
                route("proxy")
            },
        ))
        .await
        .unwrap();
        assert_eq!(proxy_val["route"], "proxy");
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        rel_direct.open();
        assert_eq!(timed(f_direct).await.unwrap()["route"], "direct");
        assert_eq!(
            warm(&cache, "c1", (1, proxy.clone())).await.unwrap()["route"],
            "proxy"
        );

        let n = calls.clone();
        let direct_fresh = cache
            .get_or_fetch(
                "c1",
                (1, direct.clone()),
                CancellationToken::new(),
                move |_| async move {
                    n.fetch_add(1, Ordering::SeqCst);
                    route("direct-fresh")
                },
            )
            .await
            .unwrap();
        assert_eq!(direct_fresh["route"], "direct-fresh");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn caller_cancellation_isolates_shared_flight() {
        let cache = UsageLimitsCache::<u64>::new();
        let (calls, stopped) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));

        let (pre, n) = (CancellationToken::new(), calls.clone());
        pre.cancel();
        let err = cache
            .get_or_fetch("c1", 1, pre, move |_| async move {
                n.fetch_add(1, Ordering::SeqCst);
                ready()
            })
            .await
            .unwrap_err();
        assert_eq!(err, "settings_usage_limits_cancelled");
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        let (st, rel) = gate();
        let tok = CancellationToken::new();
        let (n, sc, st1, rel1) = (calls.clone(), stopped.clone(), st.clone(), rel.clone());
        let mut f1 = pin!(cache.get_or_fetch("c1", 1, tok.clone(), move |stop| async move {
            n.fetch_add(1, Ordering::SeqCst);
            st1.open();
            tokio::select! {
                biased;
                _ = stop.cancelled() => { sc.fetch_add(1, Ordering::SeqCst); FlightOutcome::Error("stopped".into()) }
                _ = rel1.wait() => ready(),
            }
        }));
        let dup = |_| async { FlightOutcome::Error("dup".into()) };
        let mut f2 = pin!(cache.get_or_fetch("c1", 1, CancellationToken::new(), dup));
        assert!(poll_once(f1.as_mut()).is_pending() && poll_once(f2.as_mut()).is_pending());
        timed(st.wait()).await;

        tok.cancel();
        assert_eq!(
            timed(f1).await.unwrap_err(),
            "settings_usage_limits_cancelled"
        );
        assert_eq!(stopped.load(Ordering::SeqCst), 0);

        rel.open();
        assert_eq!(timed(f2).await.unwrap()["kind"], "ready");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn ttl_expiry_overflow_and_uncacheable_outcomes() {
        let cache = UsageLimitsCache::<u64>::new();
        let s = Duration::from_secs;
        for (slot, out, expected_ttl) in [
            (
                "c-5m",
                FlightOutcome::Cacheable {
                    value: json!({"v": 1}),
                    ttl: TTL_5M,
                },
                Some(TTL_5M),
            ),
            (
                "c-900",
                FlightOutcome::Cacheable {
                    value: json!({"v": 1}),
                    ttl: s(900),
                },
                Some(s(900)),
            ),
            (
                "c-overflow",
                FlightOutcome::Cacheable {
                    value: json!({"v": 1}),
                    ttl: Duration::MAX,
                },
                None,
            ),
            (
                "c-uncached",
                FlightOutcome::Uncacheable(json!({"v": 1})),
                None,
            ),
        ] {
            assert_eq!(fetch(&cache, slot, 1, out).await["v"], 1, "{slot}");
            if let Some(ttl) = expected_ttl {
                advance(ttl - SEC).await;
                assert_eq!(warm(&cache, slot, 1).await.unwrap()["v"], 1, "{slot}");
                advance(SEC).await;
            }
            let calls = Arc::new(AtomicUsize::new(0));
            let n = calls.clone();
            let refreshed = cache
                .get_or_fetch(slot, 1, CancellationToken::new(), move |_| async move {
                    n.fetch_add(1, Ordering::SeqCst);
                    ready()
                })
                .await
                .unwrap();
            assert_eq!(refreshed["kind"], "ready", "{slot}");
            assert_eq!(calls.load(Ordering::SeqCst), 1, "{slot}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn stale_flight_cannot_clobber_newer_cache_and_panic_recovers() {
        let cache = UsageLimitsCache::<u64>::new();
        let seq = |n| FlightOutcome::Cacheable {
            value: json!({"seq": n}),
            ttl: TTL_5M,
        };
        for (slot, stale) in [
            ("c-cacheable", seq(1)),
            (
                "c-superseded",
                FlightOutcome::Uncacheable(json!({"kind": "superseded"})),
            ),
        ] {
            let (f1, rel) = launch_gated(&cache, slot, 1, false, stale).await;
            assert_eq!(fetch(&cache, slot, 2, seq(2)).await["seq"], 2);
            rel.open();
            let _ = timed(f1).await.unwrap();
            assert_eq!(warm(&cache, slot, 2).await.unwrap()["seq"], 2, "{slot}");
        }

        let boom = |_| async { panic!("boom") };
        let err = cache
            .get_or_fetch("c-panic", 1, CancellationToken::new(), boom)
            .await
            .unwrap_err();
        assert_eq!(err, "settings_store_unavailable");
        assert_eq!(fetch(&cache, "c-panic", 1, ready()).await["kind"], "ready");
    }

    #[tokio::test(start_paused = true)]
    async fn close_drains_rejects_new_requests_and_times_out_stuck_worker() {
        let cache = UsageLimitsCache::<u64>::new();
        let (caller, rel) = launch_gated(&cache, "drain", 1, true, ready()).await;
        let mut close_fut = pin!(cache.close());
        assert!(poll_once(close_fut.as_mut()).is_pending());
        rel.open();
        timed(close_fut).await.unwrap();
        assert_eq!(
            timed(caller).await.unwrap_err(),
            "settings_store_unavailable"
        );
        assert_eq!(
            warm(&cache, "drain", 1).await.unwrap_err(),
            "settings_store_unavailable"
        );

        let stuck = UsageLimitsCache::<u64>::new();
        let late = FlightOutcome::Error("late".into());
        let (stuck_caller, rel) = launch_gated(&stuck, "stuck", 1, false, late).await;
        let mut stuck_close = pin!(stuck.close());
        assert!(poll_once(stuck_close.as_mut()).is_pending());
        advance(DRAIN_5S - Duration::from_millis(1)).await;
        assert!(poll_once(stuck_close.as_mut()).is_pending());
        advance(Duration::from_millis(1)).await;
        let err = poll_once(stuck_close.as_mut());
        assert_eq!(err, Poll::Ready(Err("settings_cleanup_unconfirmed".into())));
        rel.open();
        assert_eq!(
            timed(stuck_caller).await.unwrap_err(),
            "settings_store_unavailable"
        );
    }
}
