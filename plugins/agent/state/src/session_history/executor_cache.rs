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

use super::ExecutorTranscript;
use crate::fold::RunView;
use maka_agent_facts::durable::RunId;
use maka_event_log::StoreError;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

const EXECUTOR_VIEW_CACHE_MAX_ENTRIES: usize = 64;
const EXECUTOR_VIEW_CACHE_MAX_BYTES: usize = 32 * 1024 * 1024;

pub(super) type ExecutorViewPair = (Arc<RunView>, Arc<ExecutorTranscript>);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct ExecutorRunKey {
    pub(super) store_id: u64,
    pub(super) owner_key: String,
    pub(super) session: String,
    pub(super) run: RunId,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct FlightKey {
    run_key: ExecutorRunKey,
    revision: u64,
}

struct CachedExecutorView {
    key: ExecutorRunKey,
    revision: u64,
    view: Arc<RunView>,
    transcript: Arc<ExecutorTranscript>,
    estimated_bytes: usize,
}

struct InFlightExecutorView {
    result: Mutex<Option<Option<ExecutorViewPair>>>,
    ready: Condvar,
}

impl InFlightExecutorView {
    fn new() -> Self {
        Self {
            result: Mutex::new(None),
            ready: Condvar::new(),
        }
    }

    fn wait(&self) -> Option<ExecutorViewPair> {
        let mut guard = self.result.lock().unwrap_or_else(|e| e.into_inner());
        while guard.is_none() {
            guard = self.ready.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
        guard
            .as_ref()
            .and_then(|pair| pair.as_ref().map(|(v, t)| (Arc::clone(v), Arc::clone(t))))
    }

    fn finish(&self, value: Option<ExecutorViewPair>) {
        let mut guard = self.result.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(value);
        self.ready.notify_all();
    }
}

struct CacheState {
    entries: VecDeque<CachedExecutorView>,
    total_bytes: usize,
    max_entries: usize,
    max_bytes: usize,
    in_flight: HashMap<FlightKey, Arc<InFlightExecutorView>>,
}

impl CacheState {
    fn with_limits(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: VecDeque::with_capacity(max_entries),
            total_bytes: 0,
            max_entries,
            max_bytes,
            in_flight: HashMap::new(),
        }
    }

    fn get_exact(&mut self, key: &ExecutorRunKey, revision: u64) -> Option<ExecutorViewPair> {
        let pos = self
            .entries
            .iter()
            .position(|entry| &entry.key == key && entry.revision == revision)?;
        let entry = self.entries.remove(pos)?;
        let pair = (Arc::clone(&entry.view), Arc::clone(&entry.transcript));
        self.entries.push_back(entry);
        Some(pair)
    }

    fn get_prefix(
        &self,
        key: &ExecutorRunKey,
        target_revision: u64,
    ) -> Option<(u64, ExecutorViewPair)> {
        self.entries.iter().find_map(|entry| {
            (&entry.key == key && entry.revision < target_revision).then(|| {
                (
                    entry.revision,
                    (Arc::clone(&entry.view), Arc::clone(&entry.transcript)),
                )
            })
        })
    }

    fn insert(
        &mut self,
        key: ExecutorRunKey,
        revision: u64,
        view: Arc<RunView>,
        transcript: Arc<ExecutorTranscript>,
        estimated_bytes: usize,
    ) {
        if let Some(pos) = self.entries.iter().position(|entry| entry.key == key) {
            if self.entries[pos].revision > revision {
                return;
            }
            if let Some(old) = self.entries.remove(pos) {
                self.total_bytes = self.total_bytes.saturating_sub(old.estimated_bytes);
            }
        }
        if self.max_entries == 0 || estimated_bytes > self.max_bytes {
            return;
        }
        while self.entries.len() >= self.max_entries
            || self.total_bytes.saturating_add(estimated_bytes) > self.max_bytes
        {
            let Some(evicted) = self.entries.pop_front() else {
                break;
            };
            self.total_bytes = self.total_bytes.saturating_sub(evicted.estimated_bytes);
        }
        self.total_bytes = self.total_bytes.saturating_add(estimated_bytes);
        self.entries.push_back(CachedExecutorView {
            key,
            revision,
            view,
            transcript,
            estimated_bytes,
        });
    }
}

pub(super) struct ExecutorViewCache {
    state: Mutex<CacheState>,
}

struct InFlightGuard<'a> {
    cache: &'a ExecutorViewCache,
    flight_key: FlightKey,
    flight: Arc<InFlightExecutorView>,
    settled: bool,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        if self.settled {
            return;
        }
        {
            let mut state = self.cache.state.lock().unwrap_or_else(|e| e.into_inner());
            if state
                .in_flight
                .get(&self.flight_key)
                .is_some_and(|cur| Arc::ptr_eq(cur, &self.flight))
            {
                state.in_flight.remove(&self.flight_key);
            }
        }
        self.flight.finish(None);
    }
}

impl ExecutorViewCache {
    fn with_limits(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            state: Mutex::new(CacheState::with_limits(max_entries, max_bytes)),
        }
    }

    pub(super) fn get_or_load<F>(
        &self,
        key: ExecutorRunKey,
        target_revision: u64,
        load: F,
    ) -> Result<ExecutorViewPair, StoreError>
    where
        F: FnOnce(Option<(u64, ExecutorViewPair)>) -> Result<ExecutorViewPair, StoreError>,
    {
        let flight_key = FlightKey {
            run_key: key.clone(),
            revision: target_revision,
        };
        let lookup = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(hit) = state.get_exact(&key, target_revision) {
                return Ok(hit);
            }
            if let Some(existing) = state.in_flight.get(&flight_key) {
                Err(Arc::clone(existing))
            } else {
                let prefix = state.get_prefix(&key, target_revision);
                let created = Arc::new(InFlightExecutorView::new());
                state
                    .in_flight
                    .insert(flight_key.clone(), Arc::clone(&created));
                Ok((created, prefix))
            }
        };

        let (flight, prefix) = match lookup {
            Ok(leader) => leader,
            Err(waiter) => {
                if let Some(pair) = waiter.wait() {
                    return Ok(pair);
                }
                let prefix = self
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_prefix(&key, target_revision);
                let pair = load(prefix)?;
                let estimated_bytes = estimate_bytes(&pair.0, &pair.1);
                self.state.lock().unwrap_or_else(|e| e.into_inner()).insert(
                    key,
                    target_revision,
                    Arc::clone(&pair.0),
                    Arc::clone(&pair.1),
                    estimated_bytes,
                );
                return Ok(pair);
            }
        };

        let mut guard = InFlightGuard {
            cache: self,
            flight_key: flight_key.clone(),
            flight: Arc::clone(&flight),
            settled: false,
        };
        let pair = load(prefix)?;
        let estimated_bytes = estimate_bytes(&pair.0, &pair.1);
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.insert(
                key,
                target_revision,
                Arc::clone(&pair.0),
                Arc::clone(&pair.1),
                estimated_bytes,
            );
            if state
                .in_flight
                .get(&flight_key)
                .is_some_and(|cur| Arc::ptr_eq(cur, &flight))
            {
                state.in_flight.remove(&flight_key);
            }
        }
        flight.finish(Some((Arc::clone(&pair.0), Arc::clone(&pair.1))));
        guard.settled = true;
        Ok(pair)
    }
}

fn json_heap_bytes(root: &serde_json::Value) -> usize {
    const MAP_ENTRY: usize =
        std::mem::size_of::<(String, serde_json::Value)>() + 2 * std::mem::size_of::<usize>();
    let mut total = 0usize;
    let mut stack = vec![root];
    while let Some(value) = stack.pop() {
        match value {
            serde_json::Value::String(text) => {
                total = total.saturating_add(text.capacity());
            }
            serde_json::Value::Array(items) => {
                total = total.saturating_add(
                    items
                        .capacity()
                        .saturating_mul(std::mem::size_of::<serde_json::Value>()),
                );
                stack.extend(items.iter());
            }
            serde_json::Value::Object(fields) => {
                if !fields.is_empty() {
                    total = total.saturating_add(fields.len().saturating_mul(MAP_ENTRY));
                    for (key, child) in fields {
                        total = total.saturating_add(key.capacity());
                        stack.push(child);
                    }
                }
            }
            serde_json::Value::Number(number) => {
                total = total.saturating_add(number.to_string().len().max(8));
            }
            serde_json::Value::Null | serde_json::Value::Bool(_) => {}
        }
    }
    total
}

fn cleanup_bytes(cleanup: &maka_plugin_core::operation::OperationCleanup) -> usize {
    match cleanup {
        maka_plugin_core::operation::OperationCleanup::Failed { diagnostic } => {
            diagnostic.capacity()
        }
        maka_plugin_core::operation::OperationCleanup::Confirmed
        | maka_plugin_core::operation::OperationCleanup::Unconfirmed => 0,
    }
}

fn operation_reply_bytes(reply: &maka_plugin_core::operation::OperationReply) -> usize {
    use maka_plugin_core::operation::{OperationOutcome, OperationResult, Receipt};
    let mut bytes = 256usize;
    match &reply.receipt {
        Receipt::Recorded { outcome, cleanup } => {
            bytes = bytes.saturating_add(cleanup_bytes(cleanup));
            bytes = bytes.saturating_add(match outcome {
                OperationOutcome::Returned { result } => match result {
                    OperationResult::Success { value } => json_heap_bytes(value),
                    OperationResult::Failure { diagnostic } => diagnostic.capacity(),
                },
                OperationOutcome::Unknown { diagnostic } => diagnostic.capacity(),
                OperationOutcome::Unresolved | OperationOutcome::NotExecuted { .. } => 0,
            });
        }
        Receipt::Unavailable { diagnostic } => {
            bytes = bytes.saturating_add(diagnostic.capacity());
        }
        Receipt::NotRecorded => {}
    }
    bytes
}

fn recorded_receipt_bytes(receipt: &maka_agent_facts::operation::RecordedReceipt) -> usize {
    use maka_agent_facts::operation::{RecordedOperationResult, RecordedOutcome, RecordedReceipt};
    match receipt {
        RecordedReceipt::Recorded { outcome, cleanup } => {
            let outcome_bytes = match outcome {
                RecordedOutcome::Returned { result } => match result {
                    RecordedOperationResult::Success { value } => json_heap_bytes(value),
                    RecordedOperationResult::Failure { diagnostic } => diagnostic.capacity(),
                    RecordedOperationResult::Referenced { content, .. } => {
                        content.digest.capacity()
                    }
                },
                RecordedOutcome::Unknown { diagnostic } => diagnostic.capacity(),
                RecordedOutcome::Unresolved | RecordedOutcome::NotExecuted { .. } => 0,
            };
            outcome_bytes.saturating_add(cleanup_bytes(cleanup))
        }
        RecordedReceipt::Unavailable { diagnostic } => diagnostic.capacity(),
        RecordedReceipt::NotRecorded => 0,
    }
}

fn estimate_bytes(view: &RunView, transcript: &ExecutorTranscript) -> usize {
    use maka_agent_facts::model::ToolInput;

    let mut total = transcript
        .estimated_bytes()
        .saturating_add(2048usize)
        .saturating_add(view.steps.len().saturating_mul(128))
        .saturating_add(view.cells.len().saturating_mul(256))
        .saturating_add(view.waits.len().saturating_mul(256))
        .saturating_add(view.blockers.len().saturating_mul(256))
        .saturating_add(view.approvals.len().saturating_mul(256));

    for attempt in view.attempts.values() {
        total = total
            .saturating_add(512)
            .saturating_add(cleanup_bytes(&attempt.cleanup));
        if let Some(admission) = &attempt.admission {
            total = total.saturating_add(json_heap_bytes(&admission.upstream));
        }
        if let Some(closed) = &attempt.closed {
            total = total.saturating_add(json_heap_bytes(&closed.protocol));
            if let Some(diag) = &closed.diagnostic {
                total = total.saturating_add(diag.capacity());
            }
        }
        if let Some(interrupted) = &attempt.interrupted {
            total = total.saturating_add(interrupted.capacity());
        }
        if let Some(retry) = &attempt.retry {
            total = total.saturating_add(retry.diagnostic.capacity());
        }
    }

    for (key, tool) in &view.tools {
        total = total
            .saturating_add(512)
            .saturating_add(key.capacity())
            .saturating_add(tool.call.id.capacity())
            .saturating_add(tool.call.name.capacity());
        total = total.saturating_add(match &tool.call.input {
            ToolInput::Json(value) => json_heap_bytes(value),
            ToolInput::InvalidJson { raw } => raw.capacity(),
        });
        if let Some(opts) = &tool.call.provider_options {
            total = total.saturating_add(json_heap_bytes(opts));
        }
        if let Some(receipt) = &tool.receipt {
            total = total.saturating_add(recorded_receipt_bytes(receipt));
        }
        if let Some(provider_result) = &tool.provider_result {
            total = total.saturating_add(json_heap_bytes(&provider_result.output));
            if let Some(opts) = &provider_result.provider_options {
                total = total.saturating_add(json_heap_bytes(opts));
            }
        }
    }

    if let Some(ext) = &view.external {
        total = total
            .saturating_add(512)
            .saturating_add(cleanup_bytes(&ext.cleanup));
        if let Some(title) = &ext.session_title {
            total = total.saturating_add(title.capacity());
        }
        for name in &ext.active_tools {
            total = total.saturating_add(name.capacity().saturating_add(32));
        }
        if let Some(closed) = &ext.closed
            && let Some(diag) = &closed.diagnostic
        {
            total = total.saturating_add(diag.capacity());
        }
        for effect in ext.effects.values() {
            total = total
                .saturating_add(256)
                .saturating_add(cleanup_bytes(&effect.cleanup));
            if let Some(rejected) = &effect.rejected {
                total = total.saturating_add(rejected.diagnostic.capacity());
            }
            if let Some(observation) = &effect.observation {
                total = total.saturating_add(operation_reply_bytes(observation));
            }
        }
    }

    total
}

static EXECUTOR_VIEW_CACHE: OnceLock<ExecutorViewCache> = OnceLock::new();

pub(super) fn executor_view_cache() -> &'static ExecutorViewCache {
    EXECUTOR_VIEW_CACHE.get_or_init(|| {
        ExecutorViewCache::with_limits(
            EXECUTOR_VIEW_CACHE_MAX_ENTRIES,
            EXECUTOR_VIEW_CACHE_MAX_BYTES,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Admission, Change, ContentBlob, DriverDomain, Store};
    use maka_agent_facts::{
        durable::{
            BackendSpec, Budget, ContentRef, ExternalTaskId, Fact, RunOrigin, RunOwner, RunSpec,
            SCHEMA_VERSION, Trigger, UnixMillis,
        },
        execution::CollaborationMode,
        executor::{self, Selection},
        input::{DeliveredMessage, MessageInput, RunInput},
        language::Language,
        message::{MessageDisposition, Placement, RootSourceMessage},
    };
    use maka_event_log::{
        RootStore,
        root::{RootNamespaces, RootOwner},
    };
    use serde_json::json;
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use uuid::Uuid;

    fn sample_spec(
        owner: &RunOwner,
        session: &str,
        blob: ContentRef,
        input: ContentRef,
    ) -> RunSpec {
        RunSpec {
            schema_version: SCHEMA_VERSION,
            session_id: session.into(),
            owner: owner.clone(),
            turn_id: Uuid::new_v4().to_string(),
            origin: RunOrigin::Local,
            trigger: Trigger::Message {
                message_id: format!("m-{}", Uuid::new_v4()),
            },
            workspace: "/tmp".into(),
            permission_basis: maka_sandbox::workspace::PermissionBasis {
                boundary_revision: 1,
                binding: maka_sandbox::workspace::BindingStamp {
                    id: Uuid::new_v4(),
                    permission_epoch: 1,
                },
            },
            permission_ceiling: maka_sandbox::Permissions {
                sandbox: maka_sandbox::Sandbox::Disabled,
                approval: maka_sandbox::Approval::Never,
            },
            network_approval_ceiling: None,
            filesystem_approval_ceiling: None,
            backend: BackendSpec::Executor {
                selection: Selection {
                    executor: "codex".into(),
                    settings: Default::default(),
                },
                descriptor: blob.clone(),
            },
            collaboration: CollaborationMode::Agent,
            language: Language::EN,
            tool_discovery: false,
            allowed_tools: None,
            mcp_revision: None,
            compaction_prompt: None,
            memory_projection: None,
            memory_admission: Default::default(),
            automatic_memory_epoch: None,
            system_prompt: blob.clone(),
            tool_selection: blob,
            input,
            budget: Budget {
                tokens: None,
                retries: 2,
                deadline: None,
            },
            budget_basis: None,
        }
    }

    fn dummy_pair(owner: &RunOwner, run: RunId, revision: u64) -> ExecutorViewPair {
        let blob = ContentBlob::json(&json!({})).unwrap();
        let mut view = RunView::admitted(
            run,
            sample_spec(
                owner,
                "s1",
                blob.reference().clone(),
                blob.reference().clone(),
            ),
        )
        .unwrap();
        view.revision = revision;
        (Arc::new(view), Arc::new(ExecutorTranscript::default()))
    }

    #[test]
    fn executor_view_cache_exact_incremental_and_older_cut_behavior() {
        let owner: RunOwner = serde_json::from_value(
            json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
        )
        .unwrap();
        let run = RunId::new();
        let key = ExecutorRunKey {
            store_id: 1,
            owner_key: "owner".into(),
            session: "s1".into(),
            run,
        };
        let cache = ExecutorViewCache::with_limits(2, 1024 * 1024);
        let loads = AtomicUsize::new(0);

        let p2 = cache
            .get_or_load(key.clone(), 2, |prefix| {
                assert!(prefix.is_none());
                loads.fetch_add(1, Ordering::SeqCst);
                Ok(dummy_pair(&owner, run, 2))
            })
            .unwrap();
        assert_eq!(loads.load(Ordering::SeqCst), 1);

        let p2_hit = cache
            .get_or_load(key.clone(), 2, |_| panic!("expected cache hit"))
            .unwrap();
        assert!(Arc::ptr_eq(&p2.0, &p2_hit.0));
        assert!(Arc::ptr_eq(&p2.1, &p2_hit.1));

        let p5 = cache
            .get_or_load(key.clone(), 5, |prefix| {
                let (prev_rev, (prev_view, _)) = prefix.expect("expected prefix at rev 2");
                assert_eq!(prev_rev, 2);
                assert!(Arc::ptr_eq(&prev_view, &p2.0));
                loads.fetch_add(1, Ordering::SeqCst);
                Ok(dummy_pair(&owner, run, 5))
            })
            .unwrap();
        assert_eq!(loads.load(Ordering::SeqCst), 2);
        assert_eq!(p5.0.revision, 5);

        // Older cut loads cold without downgrading cached rev 5.
        let p3 = cache
            .get_or_load(key.clone(), 3, |prefix| {
                assert!(prefix.is_none());
                loads.fetch_add(1, Ordering::SeqCst);
                Ok(dummy_pair(&owner, run, 3))
            })
            .unwrap();
        assert_eq!(p3.0.revision, 3);
        let p5_still_cached = cache
            .get_or_load(key.clone(), 5, |_| panic!("rev 5 must stay cached"))
            .unwrap();
        assert!(Arc::ptr_eq(&p5.0, &p5_still_cached.0));

        // LRU eviction at max_entries = 2.
        let key_b = ExecutorRunKey {
            run: RunId::new(),
            ..key.clone()
        };
        let key_c = ExecutorRunKey {
            run: RunId::new(),
            ..key.clone()
        };
        cache
            .get_or_load(key_b.clone(), 1, |_| Ok(dummy_pair(&owner, key_b.run, 1)))
            .unwrap();
        cache
            .get_or_load(key.clone(), 5, |_| panic!("still cached"))
            .unwrap();
        cache
            .get_or_load(key_c.clone(), 1, |_| Ok(dummy_pair(&owner, key_c.run, 1)))
            .unwrap();
        let b_reloaded = AtomicUsize::new(0);
        cache
            .get_or_load(key_b.clone(), 1, |_| {
                b_reloaded.fetch_add(1, Ordering::SeqCst);
                Ok(dummy_pair(&owner, key_b.run, 1))
            })
            .unwrap();
        assert_eq!(b_reloaded.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn executor_view_cache_singleflight_and_error_recovery() {
        let owner: RunOwner = serde_json::from_value(
            json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
        )
        .unwrap();
        let run = RunId::new();
        let key = ExecutorRunKey {
            store_id: 2,
            owner_key: "owner".into(),
            session: "s1".into(),
            run,
        };
        let cache = Arc::new(ExecutorViewCache::with_limits(8, 1024 * 1024));
        let loads = Arc::new(AtomicUsize::new(0));
        let start = Arc::new(Barrier::new(8));
        let release = Arc::new((Mutex::new(false), Condvar::new()));

        let mut handles = Vec::new();
        for _ in 0..8 {
            let cache = Arc::clone(&cache);
            let loads = Arc::clone(&loads);
            let start = Arc::clone(&start);
            let release = Arc::clone(&release);
            let key = key.clone();
            let owner = owner.clone();
            handles.push(std::thread::spawn(move || {
                start.wait();
                cache
                    .get_or_load(key, 4, |_| {
                        loads.fetch_add(1, Ordering::SeqCst);
                        let (l, cv) = &*release;
                        let mut go = l.lock().unwrap();
                        while !*go {
                            go = cv.wait(go).unwrap();
                        }
                        Ok(dummy_pair(&owner, run, 4))
                    })
                    .unwrap()
            }));
        }

        while loads.load(Ordering::SeqCst) == 0 {
            std::thread::yield_now();
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        {
            let (l, cv) = &*release;
            *l.lock().unwrap() = true;
            cv.notify_all();
        }
        let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(loads.load(Ordering::SeqCst), 1);
        for (view, _) in &results {
            assert!(Arc::ptr_eq(view, &results[0].0));
        }

        let key_err = ExecutorRunKey {
            run: RunId::new(),
            ..key
        };
        assert!(
            cache
                .get_or_load(key_err.clone(), 1, |_| {
                    Err(StoreError::InvalidTransition("fail".into()))
                })
                .is_err()
        );
        let recovered = cache
            .get_or_load(key_err.clone(), 1, |_| {
                Ok(dummy_pair(&owner, key_err.run, 1))
            })
            .unwrap();
        assert_eq!(recovered.0.revision, 1);
    }

    #[tokio::test]
    async fn executor_view_at_incremental_matches_cold_fold_across_cuts() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        let root_owner = RootOwner::create(
            &base.join("root"),
            &RootNamespaces {
                ownership: base.join("owners"),
                control: base.join("control"),
            },
        )
        .unwrap();
        let catalog: Vec<_> = maka_event_log::ROOT_MIGRATIONS
            .iter()
            .chain(crate::MIGRATIONS)
            .copied()
            .collect();
        let root = Arc::new(
            RootStore::open(Arc::new(root_owner), &catalog)
                .await
                .unwrap(),
        );
        let data = root.data_writer().unwrap();
        let store = Store::new(data.clone(), DriverDomain::new(data.clone()).unwrap()).unwrap();
        let owner: RunOwner = serde_json::from_value(
            json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
        )
        .unwrap();
        let session = "exec-cache-session";
        let empty = ContentBlob::json(&json!({})).unwrap();
        let input_text = MessageInput::from("hello".to_string());
        let msg = RootSourceMessage {
            message: DeliveredMessage {
                message_id: format!("m-{}", Uuid::new_v4()),
                submitted_content_digest: input_text.content_digest().unwrap(),
                content: input_text.clone(),
                origin: None,
            },
            unprepared_content: input_text,
            submitted_placement: Placement::CurrentTurn,
            disposition: MessageDisposition::Steering,
            submitted_intent: None,
            from_channel: false,
        };
        let input = ContentBlob::json(&RunInput::Message {
            content: msg.message.content.clone(),
            request_fingerprint: None,
            source_messages: vec![msg],
        })
        .unwrap();
        let run = RunId::new();
        let spec = sample_spec(
            &owner,
            session,
            empty.reference().clone(),
            input.reference().clone(),
        );
        let head = store
            .admit(Admission::with_identity(
                run,
                spec,
                UnixMillis(10),
                vec![input, empty.clone()],
            ))
            .await
            .unwrap()
            .head;
        let claim = store.claim(run).await.unwrap();
        let task = ExternalTaskId::new();
        let descriptor = ContentBlob::json(&json!({"executor": "codex"})).unwrap();

        let head = store
            .append(
                &claim,
                head,
                vec![
                    Change::new(
                        Fact::ExternalTaskPrepared {
                            task,
                            descriptor: descriptor.reference().clone(),
                            live_workspace: false,
                        },
                        UnixMillis(20),
                    ),
                    Change::new(Fact::ExternalTaskAdmitted { task }, UnixMillis(30)),
                    Change::new(
                        Fact::ExternalTaskObserved {
                            task,
                            index: 0,
                            output: executor::Output::ThinkingDelta {
                                message_id: "m1".into(),
                                text: "step 1 ".into(),
                            },
                            model_time_ms: Some(12),
                        },
                        UnixMillis(40),
                    ),
                ],
                vec![descriptor],
            )
            .await
            .unwrap()
            .head;

        let history =
            super::super::SessionHistory::new(data.clone(), owner.clone(), session.into());
        let cut1 = history.capture().await.unwrap();
        let src1 = super::super::source_tree::HistoryDataSource::Live {
            history: history.clone(),
            cut: cut1.clone(),
        };
        let (v1, t1) = src1.executor_view(run).await.unwrap();
        let (v1_hit, t1_hit) = src1.executor_view(run).await.unwrap();
        assert!(Arc::ptr_eq(&v1, &v1_hit));
        assert!(Arc::ptr_eq(&t1, &t1_hit));
        assert_eq!(t1.text("m1", true).unwrap().body.to_string(), "step 1 ");

        let _head = store
            .append(
                &claim,
                head,
                vec![
                    Change::new(
                        Fact::ExternalTaskObserved {
                            task,
                            index: 1,
                            output: executor::Output::ThinkingDelta {
                                message_id: "m1".into(),
                                text: "step 2".into(),
                            },
                            model_time_ms: Some(8),
                        },
                        UnixMillis(50),
                    ),
                    Change::new(
                        Fact::ExternalTaskObserved {
                            task,
                            index: 2,
                            output: executor::Output::OutputDelta {
                                message_id: "a1".into(),
                                text: "final answer".into(),
                            },
                            model_time_ms: Some(5),
                        },
                        UnixMillis(60),
                    ),
                ],
                Vec::new(),
            )
            .await
            .unwrap();

        let cut2 = history.capture().await.unwrap();
        let src2 = super::super::source_tree::HistoryDataSource::Live {
            history: history.clone(),
            cut: cut2.clone(),
        };
        let (v2_inc, t2_inc) = src2.executor_view(run).await.unwrap();
        assert_eq!(
            t2_inc.text("m1", true).unwrap().body.to_string(),
            "step 1 step 2"
        );
        assert_eq!(
            t2_inc.text("a1", false).unwrap().body.to_string(),
            "final answer"
        );

        let cold_v2 = history.view_at(&cut2, run).await.unwrap();
        assert_eq!(*v2_inc, cold_v2);

        // Older cut matches original cut1 without downgrading cached cut2.
        let (v1_again, t1_again) = src1.executor_view(run).await.unwrap();
        assert_eq!(*v1_again, *v1);
        assert_eq!(*t1_again, *t1);
        let (v2_still_cached, _) = src2.executor_view(run).await.unwrap();
        assert!(Arc::ptr_eq(&v2_inc, &v2_still_cached));
    }

    #[test]
    fn executor_view_cache_accounts_for_external_effect_json_payload_budget() {
        use crate::external_effects::ExternalEffect;
        use crate::fold::ExternalTask;
        use maka_plugin_core::operation::{
            OperationCleanup, OperationOutcome, OperationReply, OperationResult, Receipt,
            RecoveryRef,
        };
        use std::collections::{BTreeMap, BTreeSet};

        let owner: RunOwner = serde_json::from_value(
            json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
        )
        .unwrap();
        let run = RunId::new();
        let blob = ContentBlob::json(&json!({})).unwrap();
        let mut view = RunView::admitted(
            run,
            sample_spec(
                &owner,
                "s1",
                blob.reference().clone(),
                blob.reference().clone(),
            ),
        )
        .unwrap();
        view.revision = 3;

        let reference = RecoveryRef {
            source: maka_plugin_core::deployment::DeploymentRef {
                state_domain: "host".into(),
                deployment: Uuid::new_v4(),
                revision: 1,
            },
            namespace: maka_plugin_core::composition::InstanceId(vec![Uuid::new_v4()]),
            export: "processes".into(),
            method: "exec".into(),
            operation: Uuid::new_v4(),
            fingerprint: "fp-1".into(),
            contract: maka_plugin_core::operation::RecoveryContract {
                name: "exec".into(),
                version: 1,
                transport: maka_plugin_core::contract::Transport::Local,
                digest: "sha256:00".into(),
            },
            recovery: maka_plugin_core::operation::RecoveryProtocol::JournalV1,
        };
        let mut effects = BTreeMap::new();
        effects.insert(
            Uuid::new_v4(),
            ExternalEffect {
                descriptor: blob.reference().clone(),
                display: None,
                admitted: true,
                admission_approval: None,
                rejected: None,
                reference: Some(reference.clone()),
                observation: Some(OperationReply {
                    reference,
                    receipt: Receipt::Recorded {
                        outcome: OperationOutcome::Returned {
                            result: OperationResult::Success {
                                value: json!({ "stdout": "x".repeat(8192) }),
                            },
                        },
                        cleanup: OperationCleanup::Confirmed,
                    },
                }),
                returned: None,
                missing_return: None,
                cleanup: OperationCleanup::Confirmed,
            },
        );
        view.external = Some(ExternalTask {
            task: ExternalTaskId::new(),
            descriptor: blob.reference().clone(),
            live_workspace: false,
            admitted: true,
            binding: None,
            observed: 1,
            active_tools: BTreeSet::new(),
            context_usage: None,
            model_time_ms: None,
            turn_usage: None,
            session_title: None,
            closed: None,
            cleanup: OperationCleanup::Unconfirmed,
            cleanup_not_before: None,
            steering: None,
            effects,
            publication: None,
        });

        let transcript = ExecutorTranscript::default();
        let bytes = estimate_bytes(&view, &transcript);
        assert!(
            bytes > 8192,
            "expected estimate_bytes to count 8 KiB effect stdout payload, got {bytes}"
        );

        let key = ExecutorRunKey {
            store_id: 9,
            owner_key: "owner".into(),
            session: "s1".into(),
            run,
        };
        let tight_cache = ExecutorViewCache::with_limits(8, 4096);
        let loads = AtomicUsize::new(0);
        for _ in 0..2 {
            tight_cache
                .get_or_load(key.clone(), 3, |_| {
                    loads.fetch_add(1, Ordering::SeqCst);
                    Ok((Arc::new(view.clone()), Arc::new(transcript.clone())))
                })
                .unwrap();
        }
        assert_eq!(
            loads.load(Ordering::SeqCst),
            2,
            "entry exceeding max_bytes must not be cached"
        );
    }
}
