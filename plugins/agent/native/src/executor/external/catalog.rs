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

use super::*;

const CATALOG_TTL: Duration = Duration::from_secs(300);
const CATALOG_FAILURE_TTL: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Read {
    Snapshot,
    Refresh,
    Resolve,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PrepareMode {
    ReadOnly,
    Passive,
    ForceRefresh,
}

#[derive(Default)]
pub(super) struct Catalog {
    cwd: Option<String>,
    generation: u64,
    sources: BTreeMap<ExternalRuntime, Source>,
    failure: Option<Error>,
}

#[derive(Default)]
struct Source {
    fingerprint: Option<probe_cache::ProbeFingerprint>,
    probe_epoch: u64,
    checked: Option<Instant>,
    refreshing: bool,
    last_failed: bool,
    value: Option<Value>,
    latest: Option<Result<Value, String>>,
}

impl Source {
    fn same_config(&self, fingerprint: Option<&probe_cache::ProbeFingerprint>) -> bool {
        self.fingerprint
            .as_ref()
            .zip(fingerprint)
            .is_some_and(|(old, new)| old.same_config(new))
    }

    fn ttl(&self) -> Duration {
        if self.last_failed {
            CATALOG_FAILURE_TTL
        } else {
            CATALOG_TTL
        }
    }

    fn is_hot(&self, now: Instant) -> bool {
        self.refreshing
            || self
                .checked
                .is_some_and(|checked| now.saturating_duration_since(checked) < self.ttl())
    }
}

impl Catalog {
    pub(super) fn is_current(&self, generation: u64) -> bool {
        generation == self.generation
    }

    pub(super) fn failure(&self) -> Result<(), Error> {
        self.failure.clone().map_or(Ok(()), Err)
    }

    pub(super) fn admit(
        &self,
        resources: &Arc<maka_plugin_core::work::resources::Resources>,
    ) -> Result<maka_plugin_core::work::resources::Ticket, Error> {
        self.failure()?;
        resources.reserve().map_err(|_| Error::Retired)
    }

    pub(super) fn observe(&mut self, result: &Result<Value, Error>) {
        if let Err(error @ (Error::Unknown | Error::CleanupUnconfirmed)) = result
            && !matches!(self.failure, Some(Error::CleanupUnconfirmed))
        {
            self.failure = Some(error.clone());
        }
    }

    pub(super) fn is_hot(&self, cwd: &str, runtimes: &[ExternalRuntime], now: Instant) -> bool {
        if self.cwd.as_deref() != Some(cwd) {
            return false;
        }
        runtimes.iter().all(|runtime| {
            self.sources
                .get(runtime)
                .is_some_and(|source| source.is_hot(now))
        })
    }

    pub(super) fn is_current_probe(
        &self,
        generation: u64,
        runtime: &ExternalRuntime,
        probe_epoch: u64,
    ) -> bool {
        generation == self.generation
            && self
                .sources
                .get(runtime)
                .is_some_and(|source| source.probe_epoch == probe_epoch)
    }

    pub(super) fn needs_hydration(
        &self,
        cwd: &str,
        runtime: &ExternalRuntime,
        fingerprint: Option<&probe_cache::ProbeFingerprint>,
    ) -> bool {
        if self.cwd.as_deref() != Some(cwd) {
            return true;
        }
        let Some(source) = self.sources.get(runtime) else {
            return true;
        };
        if source.fingerprint.as_ref() != fingerprint {
            return source.value.is_none() || !source.same_config(fingerprint);
        }
        source.value.is_none() && source.checked.is_none() && !source.refreshing
    }

    pub(super) fn prepare_cwd(&mut self, cwd: &str) {
        if self.cwd.as_deref() != Some(cwd) {
            self.cwd = Some(cwd.into());
            self.generation += 1;
            self.sources.clear();
        }
    }

    pub(super) fn reconcile_fingerprint(
        &mut self,
        runtime: &ExternalRuntime,
        fingerprint: Option<&probe_cache::ProbeFingerprint>,
    ) {
        let Some(source) = self.sources.get_mut(runtime) else {
            return;
        };
        let changed = match (&source.fingerprint, fingerprint) {
            (Some(existing), Some(current)) => existing != current,
            (Some(_), None) => true,
            (None, Some(_)) => {
                source.value.is_some() || source.checked.is_some() || source.refreshing
            }
            (None, None) => false,
        };
        if changed {
            if !source.same_config(fingerprint) {
                source.value = None;
            }
            source.fingerprint = fingerprint.cloned();
            source.probe_epoch = source.probe_epoch.saturating_add(1);
            source.refreshing = false;
            source.checked = None;
            source.last_failed = false;
            source.latest = None;
        }
    }

    pub(super) fn seed_stale(
        &mut self,
        runtime: ExternalRuntime,
        fingerprint: Option<probe_cache::ProbeFingerprint>,
        value: Value,
    ) {
        let source = self.sources.entry(runtime).or_default();
        if source.value.is_none() && source.checked.is_none() && !source.refreshing {
            source.fingerprint = fingerprint;
            source.value = Some(value);
        }
    }

    pub(super) fn prepare(
        &mut self,
        cwd: &str,
        runtimes: impl Iterator<Item = (ExternalRuntime, Option<probe_cache::ProbeFingerprint>)>,
        mode: PrepareMode,
        now: Instant,
    ) -> (u64, Vec<(ExternalRuntime, u64)>) {
        self.prepare_cwd(cwd);
        let mut work = Vec::new();
        if mode == PrepareMode::ReadOnly {
            return (self.generation, work);
        }
        for (runtime, fingerprint) in runtimes {
            let source = self.sources.entry(runtime.clone()).or_default();
            let should_refresh = match mode {
                PrepareMode::ReadOnly => false,
                PrepareMode::Passive => !source.is_hot(now),
                PrepareMode::ForceRefresh => !source.refreshing,
            };
            if should_refresh {
                source.fingerprint = fingerprint;
                source.refreshing = true;
                work.push((runtime, source.probe_epoch));
            }
        }
        (self.generation, work)
    }

    pub(super) fn publish(
        &mut self,
        generation: u64,
        runtime: ExternalRuntime,
        probe_epoch: u64,
        fingerprint: Option<probe_cache::ProbeFingerprint>,
        result: Result<Value, Error>,
        now: Instant,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        let Some(source) = self.sources.get_mut(&runtime) else {
            return false;
        };
        if source.probe_epoch != probe_epoch {
            return false;
        }
        source.refreshing = false;
        match result {
            Ok(value) => {
                source.checked = Some(now);
                let failed = ["installation", "models"]
                    .iter()
                    .any(|field| value[field]["kind"] == "error");
                source.last_failed = failed;
                source.latest = Some(Ok(value.clone()));
                if failed {
                    tracing::warn!(runtime = runtime.as_str(), detail = %value, "Native model discovery failed; retaining the last catalog");
                }
                if !failed {
                    source.fingerprint = fingerprint;
                }
                if !failed || source.value.is_none() {
                    source.value = Some(value);
                }
            }
            Err(error) if is_non_cacheable_probe_error(&error) => {}
            Err(error) => {
                source.checked = Some(now);
                source.last_failed = true;
                source.latest = Some(Err(error.to_string()));
                tracing::warn!(runtime = runtime.as_str(), %error, "Native model discovery failed")
            }
        }
        true
    }

    pub(super) fn snapshot(&self, selected: Option<&ExternalRuntime>) -> (Vec<Value>, bool, bool) {
        let mut values = Vec::new();
        let mut refreshing = false;
        let mut last_failed = false;
        for (runtime, source) in &self.sources {
            if selected.is_some_and(|selected| selected != runtime) {
                continue;
            }
            values.extend(source.value.clone());
            refreshing |= source.refreshing;
            last_failed |= source.last_failed;
        }
        (values, refreshing, last_failed)
    }

    pub(super) fn status_records(
        &self,
        runtimes: impl Iterator<Item = (ExternalRuntime, String)>,
    ) -> Vec<Value> {
        runtimes
            .map(|(runtime, display_name)| {
                let latest = self
                    .sources
                    .get(&runtime)
                    .and_then(|source| source.latest.as_ref());
                project_status_record(&runtime, &display_name, latest)
            })
            .collect()
    }
}

fn project_status_record(
    runtime: &ExternalRuntime,
    display_name: &str,
    latest: Option<&Result<Value, String>>,
) -> Value {
    match latest {
        Some(Ok(discovered)) => {
            let models = if *runtime == ExternalRuntime::Native(NativeRuntime::Claude)
                && discovered
                    .pointer("/installation/kind")
                    .and_then(Value::as_str)
                    == Some("available")
            {
                serde_json::json!({
                    "kind": "unsupported",
                    "detail": "Claude interactive CLI does not expose model discovery; native default is available"
                })
            } else if let Some(models) = discovered
                .pointer("/models/models")
                .and_then(Value::as_array)
            {
                serde_json::json!({"kind": "ready", "count": models.len()})
            } else {
                discovered["models"].clone()
            };
            let usage_limits = discovered
                .get("usageLimits")
                .and_then(Value::as_bool)
                .unwrap_or_else(
                    || matches!(runtime, ExternalRuntime::Native(n) if n.reports_usage_limits()),
                );
            let mut record = serde_json::json!({
                "id": runtime.as_str(),
                "name": display_name,
                "usageLimits": usage_limits,
                "installation": discovered["installation"],
                "authentication": discovered["authentication"],
                "models": models
            });
            if let Some(protocol) = discovered.get("protocolVersion").and_then(Value::as_str) {
                record["protocolVersion"] = serde_json::json!(protocol);
            }
            record
        }
        Some(Err(detail)) => serde_json::json!({
            "id": runtime.as_str(),
            "name": display_name,
            "usageLimits": false,
            "installation": {"kind": "error", "detail": detail},
            "authentication": {"kind": "unknown"},
            "models": {"kind": "error", "detail": detail}
        }),
        None => serde_json::json!({
            "id": runtime.as_str(),
            "name": display_name,
            "usageLimits": false,
            "installation": {"kind": "error", "detail": "External runtime discovery did not complete"},
            "authentication": {"kind": "unknown"},
            "models": {"kind": "error", "detail": "External runtime discovery did not complete"}
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_fp(mtime_secs: u64) -> probe_cache::ProbeFingerprint {
        probe_cache::ProbeFingerprint {
            runtime: "antigravity".into(),
            binary_path: "/usr/local/bin/agy".into(),
            binary_mtime_secs: mtime_secs,
            binary_mtime_nanos: 0,
            binary_size: 4096,
            content_digest: None,
            config_digest: "b".repeat(64),
        }
    }

    #[test]
    fn fresh_prepare_and_publish_skip_redundant_refresh_without_clock_underflow() {
        let mut catalog = Catalog::default();
        let rt = ExternalRuntime::Native(NativeRuntime::Codex);
        let one = std::slice::from_ref(&rt);
        let t0 = Instant::now();

        let (g, work) = prep(&mut catalog, one, PrepareMode::Passive, t0);
        assert_eq!(work, vec![(rt.clone(), 0)]);
        let empty =
            serde_json::json!({"installation": {"kind": "available"}, "models": {"models": []}});
        assert!(catalog.publish(g, rt.clone(), 0, None, Ok(empty), t0));
        assert!(
            prep(&mut catalog, one, PrepareMode::Passive, t0)
                .1
                .is_empty()
        );
    }

    #[test]
    fn reconcile_fingerprint_bumps_probe_epoch_and_drops_stale_publish() {
        let mut catalog = Catalog::default();
        let runtime = ExternalRuntime::Native(NativeRuntime::Antigravity);
        let fp1 = test_fp(100);
        let fp2 = test_fp(200);
        let t0 = Instant::now();

        catalog.prepare_cwd("cwd");
        catalog.seed_stale(
            runtime.clone(),
            Some(fp1.clone()),
            serde_json::json!({"installation": {"kind": "available"}, "models": {"kind": "ok", "models": [{"id": "v1"}]}}),
        );
        let (generation, work1) = catalog.prepare(
            "cwd",
            [(runtime.clone(), Some(fp1.clone()))].into_iter(),
            PrepareMode::Passive,
            t0,
        );
        assert_eq!(work1, vec![(runtime.clone(), 0)]);

        catalog.reconcile_fingerprint(&runtime, Some(&fp2));
        let (_, work2) = catalog.prepare(
            "cwd",
            [(runtime.clone(), Some(fp2.clone()))].into_iter(),
            PrepareMode::Passive,
            t0,
        );
        assert_eq!(work2, vec![(runtime.clone(), 1)]);

        assert!(!catalog.publish(
            generation,
            runtime.clone(),
            0,
            Some(fp1),
            Ok(serde_json::json!({"installation": {"kind": "available"}, "models": {"kind": "ok", "models": [{"id": "stale-v1"}]}})),
            t0,
        ));
        let (vals, refreshing, _) = catalog.snapshot(Some(&runtime));
        assert_eq!(vals[0]["models"]["models"][0]["id"], "v1");
        assert!(refreshing);

        assert!(catalog.publish(
            generation,
            runtime.clone(),
            1,
            Some(fp2),
            Ok(serde_json::json!({"installation": {"kind": "available"}, "models": {"kind": "ok", "models": [{"id": "v2"}]}})),
            t0,
        ));
        let (vals, refreshing, _) = catalog.snapshot(Some(&runtime));
        assert!(!refreshing);
        assert_eq!(vals[0]["models"]["models"][0]["id"], "v2");

        catalog.reconcile_fingerprint(&runtime, None);
        let (vals, refreshing, _) = catalog.snapshot(Some(&runtime));
        assert!(vals.is_empty());
        assert!(!refreshing);
    }

    fn ok_catalog(id: &str) -> Value {
        serde_json::json!({"installation": {"kind": "available"}, "authentication": {"kind": "authenticated"}, "models": {"kind": "ok", "models": [{"id": id}]}})
    }

    fn prep(
        c: &mut Catalog,
        rs: &[ExternalRuntime],
        mode: PrepareMode,
        now: Instant,
    ) -> (u64, Vec<(ExternalRuntime, u64)>) {
        c.prepare("cwd", rs.iter().cloned().map(|r| (r, None)), mode, now)
    }

    fn probe_one(
        c: &mut Catalog,
        r: &ExternalRuntime,
        mode: PrepareMode,
        now: Instant,
    ) -> (u64, u64) {
        let (g, work) = prep(c, std::slice::from_ref(r), mode, now);
        assert_eq!(work.len(), 1);
        assert_eq!(&work[0].0, r);
        (g, work[0].1)
    }

    #[test]
    fn catalog_ttl_failure_backoff_and_force_refresh_singleflight() {
        let agy = ExternalRuntime::Native(NativeRuntime::Antigravity);
        let codex = ExternalRuntime::Native(NativeRuntime::Codex);
        let sec = Duration::from_secs;
        let t0 = Instant::now();
        let t_done = t0 + sec(5);
        let one = std::slice::from_ref(&agy);

        for (outcome, ttl) in [
            (Ok(ok_catalog("m1")), CATALOG_TTL),
            (
                Ok(
                    serde_json::json!({"installation": {"kind": "available"}, "authentication": {"kind": "unknown"}, "models": {"kind": "error", "detail": "rate limited"}}),
                ),
                CATALOG_FAILURE_TTL,
            ),
            (Err(Error::Provider("429".into())), CATALOG_FAILURE_TTL),
        ] {
            let mut c = Catalog::default();
            let (g, ep) = probe_one(&mut c, &agy, PrepareMode::Passive, t0);
            assert!(c.publish(g, agy.clone(), ep, None, outcome, t_done));

            let t_before = t_done + ttl - sec(1);
            let t_exp = t_done + ttl;
            assert!(c.is_hot("cwd", one, t_before));
            assert!(
                prep(&mut c, one, PrepareMode::Passive, t_before)
                    .1
                    .is_empty()
            );
            assert!(!c.is_hot("cwd", one, t_exp));

            let (g, ep2) = probe_one(&mut c, &agy, PrepareMode::ForceRefresh, t_done + sec(1));
            assert!(
                prep(&mut c, one, PrepareMode::ForceRefresh, t_done + sec(2))
                    .1
                    .is_empty()
            );
            assert!(c.publish(
                g,
                agy.clone(),
                ep2,
                None,
                Err(Error::Cancelled),
                t_done + sec(3)
            ));
            assert!(c.is_hot("cwd", one, t_before));
            assert!(!c.is_hot("cwd", one, t_exp));
            let _ = probe_one(&mut c, &agy, PrepareMode::Passive, t_exp);
        }

        let mut c = Catalog::default();
        let (g, ep) = probe_one(&mut c, &agy, PrepareMode::Passive, t0);
        assert!(c.publish(g, agy.clone(), ep, None, Ok(ok_catalog("m2")), t_done));
        let both = [agy.clone(), codex.clone()];
        let t_dual = t_done + sec(60);
        assert!(!c.is_hot("cwd", &both, t_dual));
        assert_eq!(
            prep(&mut c, &both, PrepareMode::Passive, t_dual).1,
            vec![(codex.clone(), 0)]
        );
        assert!(c.publish(g, codex, 0, None, Ok(ok_catalog("c1")), t_dual + sec(2)));
        assert_eq!(
            prep(&mut c, &both, PrepareMode::Passive, t_done + CATALOG_TTL).1,
            vec![(agy, 0)]
        );
    }
}
