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

use super::{ExecutorTranscript, HistoryCut, RunOwner};
use crate::fold::RunView;
use maka_agent_facts::{durable::RunId, history_snapshot::SnapshotId};
use maka_event_log::StoreError;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

const EXECUTOR_VIEW_CACHE_MAX_ENTRIES: usize = 64;
const EXECUTOR_SCAN_CACHE_MAX_ENTRIES: usize = 32;
const EXECUTOR_VIEW_CACHE_MAX_BYTES: usize = 32 * 1024 * 1024;

pub(in crate::session_history) type ExecutorViewPair = (Arc<RunView>, Arc<ExecutorTranscript>);

#[derive(Clone, Eq, PartialEq)]
pub(in crate::session_history) enum ExecutorScanScope {
    Live {
        store_id: Option<u64>,
        owner: RunOwner,
        session: String,
        cut: HistoryCut,
    },
    Snapshot {
        store_id: Option<u64>,
        snapshot: SnapshotId,
    },
}

struct ExecutorScanEntry {
    scope: ExecutorScanScope,
    run: RunId,
    pair: ExecutorViewPair,
    estimated_bytes: usize,
}

#[derive(Default)]
pub struct ExecutorScanCache {
    entries: VecDeque<ExecutorScanEntry>,
    total_bytes: usize,
}

impl ExecutorScanCache {
    pub(in crate::session_history) fn get(
        &mut self,
        scope: &ExecutorScanScope,
        run: RunId,
    ) -> Option<ExecutorViewPair> {
        let index = self
            .entries
            .iter()
            .position(|entry| &entry.scope == scope && entry.run == run)?;
        let entry = self.entries.remove(index)?;
        let pair = entry.pair.clone();
        self.entries.push_back(entry);
        Some(pair)
    }

    pub(in crate::session_history) fn scope_runs(
        &self,
        scope: &ExecutorScanScope,
    ) -> BTreeMap<RunId, ExecutorViewPair> {
        self.entries
            .iter()
            .filter(|entry| &entry.scope == scope)
            .map(|entry| (entry.run, entry.pair.clone()))
            .collect()
    }

    pub(in crate::session_history) fn insert(
        &mut self,
        scope: ExecutorScanScope,
        run: RunId,
        pair: ExecutorViewPair,
    ) {
        let estimated_bytes = estimate_bytes(&pair.0, &pair.1);
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.scope == scope && entry.run == run)
            && let Some(entry) = self.entries.remove(index)
        {
            self.total_bytes = self.total_bytes.saturating_sub(entry.estimated_bytes);
        }
        while self.entries.len() >= EXECUTOR_SCAN_CACHE_MAX_ENTRIES
            || (self.entries.len() > 2
                && self.total_bytes.saturating_add(estimated_bytes) > EXECUTOR_VIEW_CACHE_MAX_BYTES)
        {
            let Some(entry) = self.entries.pop_front() else {
                break;
            };
            self.total_bytes = self.total_bytes.saturating_sub(entry.estimated_bytes);
        }
        self.total_bytes = self.total_bytes.saturating_add(estimated_bytes);
        self.entries.push_back(ExecutorScanEntry {
            scope,
            run,
            pair,
            estimated_bytes,
        });
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct ExecutorRunKey {
    pub(super) store_id: u64,
    pub(super) scope: ExecutorScope,
    pub(super) run: RunId,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum ExecutorScope {
    Live { owner_key: String, session: String },
    Snapshot { snapshot: SnapshotId },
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
        let (flight, prefix) = loop {
            let waiter = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(hit) = state.get_exact(&key, target_revision) {
                    return Ok(hit);
                }
                if let Some(existing) = state.in_flight.get(&flight_key) {
                    Arc::clone(existing)
                } else {
                    let prefix = state.get_prefix(&key, target_revision);
                    let flight = Arc::new(InFlightExecutorView::new());
                    state
                        .in_flight
                        .insert(flight_key.clone(), Arc::clone(&flight));
                    break (flight, prefix);
                }
            };
            if let Some(pair) = waiter.wait() {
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
            flight.finish(Some(pair.clone()));
            state.in_flight.remove(&flight_key);
        }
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

fn estimate_bytes(view: &RunView, transcript: &ExecutorTranscript) -> usize {
    let mut total = transcript
        .estimated_bytes()
        .saturating_add(2048usize)
        .saturating_add(view.cells.len().saturating_mul(256));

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
static COLD_LOADS: OnceLock<Mutex<HashMap<RunId, usize>>> = OnceLock::new();

#[cfg(test)]
pub(super) fn record_cold_load(run: RunId) {
    *COLD_LOADS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap()
        .entry(run)
        .or_default() += 1;
}

#[cfg(test)]
fn cold_loads(run: RunId) -> usize {
    COLD_LOADS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap()
        .get(&run)
        .copied()
        .unwrap_or_default()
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
        executor::Selection,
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
            host_capabilities: Default::default(),
            network_approval_ceiling: None,
            filesystem_approval_ceiling: None,
            backend: BackendSpec::Executor {
                selection: Selection {
                    host_root_id: None,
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
            work_facts_delta: None,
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
    fn executor_view_cache_singleflight_and_error_recovery() {
        use std::{sync::mpsc, thread, time::Duration};

        let owner = serde_json::from_value(
            json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
        )
        .unwrap();
        let key = ExecutorRunKey {
            store_id: 2,
            scope: ExecutorScope::Live {
                owner_key: "owner".into(),
                session: "s1".into(),
            },
            run: RunId::new(),
        };
        let cache = ExecutorViewCache::with_limits(8, 1024 * 1024);
        let loads = AtomicUsize::new(0);
        let start = Barrier::new(5);
        let (entered, leader_entered) = mpsc::channel();
        let (cancel, leader_cancelled) = mpsc::channel();
        let (done, waiter_done) = mpsc::channel();

        thread::scope(|scope| {
            let (leader_cache, leader_key, loads) = (&cache, &key, &loads);
            let load = move || {
                leader_cache.get_or_load(leader_key.clone(), 1, move |_| {
                    loads.fetch_add(1, Ordering::SeqCst);
                    entered.send(()).unwrap();
                    leader_cancelled.recv().unwrap();
                    Err(std::io::Error::from(std::io::ErrorKind::Interrupted).into())
                })
            };
            let leader = scope.spawn(load);
            leader_entered.recv().unwrap();
            let waiters: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        let pair = cache
                            .get_or_load(key.clone(), 1, |_| {
                                loads.fetch_add(1, Ordering::SeqCst);
                                Ok(dummy_pair(&owner, key.run, 1))
                            })
                            .unwrap();
                        done.send(()).unwrap();
                        pair
                    })
                })
                .collect();
            start.wait();
            let blocked = waiter_done.recv_timeout(Duration::from_millis(50)).is_err();
            cancel.send(()).unwrap();

            assert!(blocked);
            assert!(
                matches!(leader.join().unwrap(), Err(StoreError::Io(e)) if e.kind() == std::io::ErrorKind::Interrupted)
            );
            let views: Vec<_> = waiters
                .into_iter()
                .map(|handle| handle.join().unwrap().0)
                .collect();
            assert_eq!(loads.load(Ordering::SeqCst), 2);
            assert!(views.iter().all(|view| Arc::ptr_eq(view, &views[0])));
        });
    }

    struct ExecutorFixture {
        _temp: tempfile::TempDir,
        _root: Arc<RootStore>,
        history: super::super::SessionHistory,
        store: Store,
        run: RunId,
        head: crate::Head,
    }

    async fn executor_fixture() -> ExecutorFixture {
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
        let history = super::super::SessionHistory::new(data, owner, session.into());
        ExecutorFixture {
            _temp: temp,
            _root: root,
            history,
            store,
            run,
            head,
        }
    }

    #[tokio::test]
    async fn executor_view_at_incremental_matches_cold_fold_across_cuts() {
        let ExecutorFixture {
            history,
            store,
            run,
            head,
            ..
        } = &executor_fixture().await;
        let (run, head) = (*run, *head);
        let claim = store.claim(run).await.unwrap();
        let task = ExternalTaskId::new();
        let descriptor = ContentBlob::json(&json!({"executor": "codex"})).unwrap();

        use super::super::{snapshot::CaptureRequest, source_tree::SourceTree};
        use maka_agent_facts::tool_call::{ToolStageResolution, tool_use_id};

        let observed = |index, output| {
            Change::new(
                Fact::ExternalTaskObserved {
                    task,
                    index,
                    output: serde_json::from_value(output).unwrap(),
                    model_time_ms: Some(8),
                },
                UnixMillis(40),
            )
        };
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
                    observed(
                        0,
                        json!({"type":"thinking_delta","messageId":"m1","text":"step 1 "}),
                    ),
                    observed(
                        1,
                        json!({"type":"tool_start","toolCallId":"shell","name":"shell","input":{}}),
                    ),
                    observed(
                        2,
                        json!({"type":"tool_progress","toolCallId":"shell","text":"a"}),
                    ),
                    observed(
                        3,
                        json!({"type":"tool_progress","toolCallId":"shell","text":"ab"}),
                    ),
                ],
                vec![descriptor],
            )
            .await
            .unwrap()
            .head;

        let stop = tokio_util::sync::CancellationToken::new();
        let cut1 = history.capture().await.unwrap();
        let live = SourceTree::live(history, &cut1).await.unwrap();
        let snapshot = history
            .capture_snapshot(
                CaptureRequest {
                    id: SnapshotId::new(),
                    cut: cut1,
                },
                stop.clone(),
            )
            .await
            .unwrap();
        let snapshot_tree = SourceTree::snapshot(&snapshot).await.unwrap();
        let snapshot_id = Some(snapshot.id());
        let id = tool_use_id(run, &format!("{task}:shell"));
        let stages = async |tree: &SourceTree, snapshot| {
            tree.resolve_tools_in_segment(
                &[],
                snapshot,
                vec![id.clone()],
                &mut ExecutorScanCache::default(),
                &stop,
            )
            .await
            .unwrap()
            .remove(&id)
            .unwrap()
        };
        for (tree, snapshot) in [(&live, None), (&snapshot_tree, snapshot_id)] {
            assert!(matches!(
                stages(tree, snapshot).await,
                ToolStageResolution::Resolved {
                    call: Some(_),
                    winner: None
                }
            ));
        }
        let src1 = live.source_for_path(&[], None).await.unwrap();
        let snapshot_src = snapshot_tree
            .source_for_path(&[], snapshot_id)
            .await
            .unwrap();
        let (v1, t1) = src1
            .executor_view(run, &mut ExecutorScanCache::default())
            .await
            .unwrap();
        let (snap_view, snap_text) = snapshot_src
            .executor_view(run, &mut ExecutorScanCache::default())
            .await
            .unwrap();
        assert!(!Arc::ptr_eq(&v1, &snap_view));
        assert!(!Arc::ptr_eq(&t1, &snap_text));
        assert_eq!(*t1, *snap_text);
        assert_eq!(t1.text("m1", true).unwrap().body.to_string(), "step 1 ");
        for (source, view, text) in [(&src1, &v1, &t1), (&snapshot_src, &snap_view, &snap_text)] {
            let (cached_view, cached_text) = source
                .executor_view(run, &mut ExecutorScanCache::default())
                .await
                .unwrap();
            assert!(Arc::ptr_eq(view, &cached_view) && Arc::ptr_eq(text, &cached_text));
        }

        store
            .append(
                &claim,
                head,
                vec![
                    observed(
                        4,
                        json!({"type":"thinking_delta","messageId":"m1","text":"step 2"}),
                    ),
                    observed(
                        5,
                        json!({"type":"output_delta","messageId":"a1","text":"final answer"}),
                    ),
                    observed(
                        6,
                        json!({"type":"tool_result","toolCallId":"shell","text":"returned"}),
                    ),
                ],
                Vec::new(),
            )
            .await
            .unwrap();

        let cut2 = history.capture().await.unwrap();
        let tree2 = SourceTree::live(history, &cut2).await.unwrap();
        assert!(matches!(
            stages(&tree2, None).await,
            ToolStageResolution::Resolved {
                call: Some(_),
                winner: Some(_)
            }
        ));
        assert!(matches!(
            stages(&snapshot_tree, snapshot_id).await,
            ToolStageResolution::Resolved {
                call: Some(_),
                winner: None
            }
        ));

        let src2 = tree2.source_for_path(&[], None).await.unwrap();
        let (v2_inc, t2_inc) = src2
            .executor_view(run, &mut ExecutorScanCache::default())
            .await
            .unwrap();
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

        let (v1_again, t1_again) = src1
            .executor_view(run, &mut ExecutorScanCache::default())
            .await
            .unwrap();
        assert_eq!(*v1_again, *v1);
        assert_eq!(*t1_again, *t1);
        let (v2_still_cached, _) = src2
            .executor_view(run, &mut ExecutorScanCache::default())
            .await
            .unwrap();
        assert!(Arc::ptr_eq(&v2_inc, &v2_still_cached));
    }
    #[tokio::test]
    async fn older_cut_reuses_executor_replay_between_tool_batches_and_projection() {
        use super::super::{snapshot::CaptureRequest, source_tree::SourceTree};
        use maka_agent_facts::tool_call::{ToolStageResolution, tool_use_id};
        use tokio_util::sync::CancellationToken;

        let ExecutorFixture {
            history,
            store,
            run,
            head,
            ..
        } = &executor_fixture().await;
        let run = *run;
        let claim = store.claim(run).await.unwrap();
        let task = ExternalTaskId::new();
        let descriptor = ContentBlob::json(&json!({"executor":"codex"})).unwrap();
        let at = UnixMillis(40);
        let observed = |index, output| {
            Change::new(
                Fact::ExternalTaskObserved {
                    task,
                    index,
                    output: serde_json::from_value(output).unwrap(),
                    model_time_ms: None,
                },
                at,
            )
        };
        let changes = [
            Change::new(
                Fact::ExternalTaskPrepared {
                    task,
                    descriptor: descriptor.reference().clone(),
                    live_workspace: false,
                },
                at,
            ),
            Change::new(Fact::ExternalTaskAdmitted { task }, at),
        ]
        .into_iter()
        .chain((0..64).map(|index| {
            observed(
                index,
                json!({
                    "type":"tool_start","toolCallId":index.to_string(),"name":"shell","input":{}
                }),
            )
        }));
        let head = store
            .append(&claim, *head, changes.collect(), vec![descriptor])
            .await
            .unwrap()
            .head;
        let cut1 = history.capture().await.unwrap();
        store
            .append(
                &claim,
                head,
                vec![observed(
                    64,
                    json!({
                        "type":"output_delta","messageId":"future","text":"later"
                    }),
                )],
                vec![],
            )
            .await
            .unwrap();

        let cut2 = history.capture().await.unwrap();
        let latest = SourceTree::live(history, &cut2)
            .await
            .unwrap()
            .source_for_path(&[], None)
            .await
            .unwrap();
        let (latest_view, _) = latest
            .executor_view(run, &mut ExecutorScanCache::default())
            .await
            .unwrap();
        let stop = CancellationToken::new();
        let live = SourceTree::live(history, &cut1).await.unwrap();
        let snapshot = history
            .capture_snapshot(
                CaptureRequest {
                    id: SnapshotId::new(),
                    cut: cut1,
                },
                stop.clone(),
            )
            .await
            .unwrap();
        let snapshot_tree = SourceTree::snapshot(&snapshot).await.unwrap();

        for (tree, snapshot) in [(&live, None), (&snapshot_tree, Some(snapshot.id()))] {
            let source = tree.source_for_path(&[], snapshot).await.unwrap();
            let before = cold_loads(run);
            let mut scan = ExecutorScanCache::default();
            for page in 0..4 {
                let ids = (page * 16..(page + 1) * 16)
                    .map(|id| tool_use_id(run, &format!("{task}:{id}")))
                    .collect();
                let stages = tree
                    .resolve_tools_in_segment(&[], snapshot, ids, &mut scan, &stop)
                    .await
                    .unwrap();
                assert_eq!(stages.len(), 16);
                assert!(stages.values().all(|value| matches!(
                    value,
                    ToolStageResolution::Resolved {
                        call: Some(_),
                        winner: None
                    }
                )));
                let (view, transcript) = source.executor_view(run, &mut scan).await.unwrap();
                assert!(view.revision < latest_view.revision);
                assert!(transcript.text("future", false).is_none());
            }
            assert_eq!(cold_loads(run) - before, 1);
        }
        let (cached_latest, _) = latest
            .executor_view(run, &mut ExecutorScanCache::default())
            .await
            .unwrap();
        assert!(Arc::ptr_eq(&latest_view, &cached_latest));
    }
}
