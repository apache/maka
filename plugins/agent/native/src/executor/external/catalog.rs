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
        fingerprint: &probe_cache::ProbeFingerprint,
    ) {
        let Some(source) = self.sources.get_mut(runtime) else {
            return;
        };
        if source
            .fingerprint
            .as_ref()
            .is_some_and(|existing| existing != fingerprint)
        {
            source.fingerprint = Some(fingerprint.clone());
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
        runtimes: impl Iterator<Item = ExternalRuntime>,
        refresh: bool,
    ) -> (u64, Vec<ExternalRuntime>) {
        self.prepare_cwd(cwd);
        let mut work = Vec::new();
        if refresh {
            for runtime in runtimes {
                let source = self
                    .sources
                    .entry(runtime.clone())
                    .or_insert_with(|| Source {
                        fingerprint: None,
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
                    source.refreshing = true;
                    work.push(runtime);
                }
            }
        }
        (self.generation, work)
    }

    pub(super) fn publish(
        &mut self,
        generation: u64,
        runtime: ExternalRuntime,
        fingerprint: Option<probe_cache::ProbeFingerprint>,
        result: Result<Value, Error>,
    ) {
        if generation != self.generation {
            return;
        }
        let Some(source) = self.sources.get_mut(&runtime) else {
            return;
        };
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

    #[test]
    fn fresh_prepare_publish_and_invalidate_schedule_refreshes_without_clock_underflow() {
        let mut catalog = Catalog::default();
        let runtime = ExternalRuntime::Native(NativeRuntime::Codex);

        let (generation, work) = catalog.prepare("cwd", [runtime.clone()].into_iter(), true);
        assert_eq!(work, vec![runtime.clone()]);

        catalog.publish(
            generation,
            runtime.clone(),
            None,
            Ok(serde_json::json!({
                "installation": {"kind": "available"},
                "models": {"models": []},
            })),
        );

        let (_, second) = catalog.prepare("cwd", [runtime.clone()].into_iter(), true);
        assert!(second.is_empty());

        catalog.invalidate();
        let (_, refreshed) = catalog.prepare("cwd", [runtime.clone()].into_iter(), true);
        assert_eq!(refreshed, vec![runtime]);
    }
}
