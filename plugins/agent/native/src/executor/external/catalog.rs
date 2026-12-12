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
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Read {
    Snapshot,
    Refresh,
    Resolve,
}

#[derive(Default)]
pub(super) struct Catalog {
    cwd: Option<String>,
    generation: u64,
    sources: BTreeMap<ExternalRuntime, Source>,
    failure: Option<Error>,
}

struct Source {
    fingerprint: Option<probe_cache::ProbeFingerprint>,
    probe_epoch: u64,
    checked: Option<Instant>,
    refreshing: bool,
    last_failed: bool,
    value: Option<Value>,
    latest: Option<Result<Value, String>>,
}

impl Catalog {
    pub(super) fn is_current(&self, generation: u64) -> bool {
        generation == self.generation
    }

    pub(super) fn failure(&self) -> Result<(), Error> {
        self.failure.clone().map_or(Ok(()), Err)
    }

    pub(super) fn invalidate(&mut self) {
        for source in self.sources.values_mut() {
            source.checked = None;
        }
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

    pub(super) fn is_hot(&self, cwd: &str, runtimes: &[ExternalRuntime]) -> bool {
        if self.cwd.as_deref() != Some(cwd) {
            return false;
        }
        runtimes.iter().all(|runtime| {
            self.sources.get(runtime).is_some_and(|source| {
                source.refreshing
                    || source
                        .checked
                        .is_some_and(|checked| checked.elapsed() < Duration::from_secs(30))
            })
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
            return true;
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
            source.fingerprint = fingerprint.cloned();
            source.probe_epoch = source.probe_epoch.saturating_add(1);
            source.refreshing = false;
            source.checked = None;
            source.last_failed = false;
            source.value = None;
            source.latest = None;
        }
    }

    pub(super) fn seed_stale(
        &mut self,
        runtime: ExternalRuntime,
        fingerprint: Option<probe_cache::ProbeFingerprint>,
        value: Value,
    ) {
        let source = self.sources.entry(runtime).or_insert_with(|| Source {
            fingerprint: None,
            probe_epoch: 0,
            checked: None,
            refreshing: false,
            last_failed: false,
            value: None,
            latest: None,
        });
        if source.value.is_none() && source.checked.is_none() && !source.refreshing {
            source.fingerprint = fingerprint;
            source.value = Some(value);
        }
    }

    pub(super) fn prepare(
        &mut self,
        cwd: &str,
        runtimes: impl Iterator<Item = (ExternalRuntime, Option<probe_cache::ProbeFingerprint>)>,
        refresh: bool,
    ) -> (u64, Vec<(ExternalRuntime, u64)>) {
        self.prepare_cwd(cwd);
        let mut work = Vec::new();
        if refresh {
            for (runtime, fingerprint) in runtimes {
                let source = self
                    .sources
                    .entry(runtime.clone())
                    .or_insert_with(|| Source {
                        fingerprint: fingerprint.clone(),
                        probe_epoch: 0,
                        checked: None,
                        refreshing: false,
                        last_failed: false,
                        value: None,
                        latest: None,
                    });
                if !source.refreshing
                    && source
                        .checked
                        .is_none_or(|checked| checked.elapsed() >= Duration::from_secs(30))
                {
                    source.fingerprint = fingerprint;
                    source.refreshing = true;
                    work.push((runtime, source.probe_epoch));
                }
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
        source.checked = Some(Instant::now());
        match result {
            Ok(value) => {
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
            Err(error) => {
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
            config_digest: "b".repeat(64),
        }
    }

    #[test]
    fn fresh_prepare_publish_and_invalidate_schedule_refreshes_without_clock_underflow() {
        let mut catalog = Catalog::default();
        let runtime = ExternalRuntime::Native(NativeRuntime::Codex);

        let (generation, work) =
            catalog.prepare("cwd", [(runtime.clone(), None)].into_iter(), true);
        assert_eq!(work, vec![(runtime.clone(), 0)]);

        assert!(catalog.publish(
            generation,
            runtime.clone(),
            0,
            None,
            Ok(serde_json::json!({
                "installation": {"kind": "available"},
                "models": {"models": []},
            })),
        ));

        let (_, second) = catalog.prepare("cwd", [(runtime.clone(), None)].into_iter(), true);
        assert!(second.is_empty());

        catalog.invalidate();
        let (_, refreshed) = catalog.prepare("cwd", [(runtime.clone(), None)].into_iter(), true);
        assert_eq!(refreshed, vec![(runtime, 0)]);
    }

    #[test]
    fn reconcile_fingerprint_bumps_probe_epoch_and_drops_stale_publish() {
        let mut catalog = Catalog::default();
        let runtime = ExternalRuntime::Native(NativeRuntime::Antigravity);
        let fp1 = test_fp(100);
        let fp2 = test_fp(200);

        catalog.prepare_cwd("cwd");
        catalog.seed_stale(
            runtime.clone(),
            Some(fp1.clone()),
            serde_json::json!({"installation": {"kind": "available"}, "models": {"kind": "ok", "models": [{"id": "v1"}]}}),
        );
        let (generation, work1) = catalog.prepare(
            "cwd",
            [(runtime.clone(), Some(fp1.clone()))].into_iter(),
            true,
        );
        assert_eq!(work1, vec![(runtime.clone(), 0)]);

        catalog.reconcile_fingerprint(&runtime, Some(&fp2));
        let (_, work2) = catalog.prepare(
            "cwd",
            [(runtime.clone(), Some(fp2.clone()))].into_iter(),
            true,
        );
        assert_eq!(work2, vec![(runtime.clone(), 1)]);

        assert!(!catalog.publish(
            generation,
            runtime.clone(),
            0,
            Some(fp1),
            Ok(serde_json::json!({"installation": {"kind": "available"}, "models": {"kind": "ok", "models": [{"id": "stale-v1"}]}})),
        ));
        let (vals, refreshing, _) = catalog.snapshot(Some(&runtime));
        assert!(vals.is_empty());
        assert!(refreshing);

        assert!(catalog.publish(
            generation,
            runtime.clone(),
            1,
            Some(fp2),
            Ok(serde_json::json!({"installation": {"kind": "available"}, "models": {"kind": "ok", "models": [{"id": "v2"}]}})),
        ));
        let (vals, refreshing, _) = catalog.snapshot(Some(&runtime));
        assert!(!refreshing);
        assert_eq!(vals[0]["models"]["models"][0]["id"], "v2");

        catalog.reconcile_fingerprint(&runtime, None);
        let (vals, refreshing, _) = catalog.snapshot(Some(&runtime));
        assert!(vals.is_empty());
        assert!(!refreshing);
    }
}
