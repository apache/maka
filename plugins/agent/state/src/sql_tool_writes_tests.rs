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
use crate::{artifacts::ArtifactBatch, store::DriverClaim};
use maka_agent_facts::{
    accounting::{ModelEvidence, Outcome},
    artifact::ToolReturn,
    cells::{CellEvent, CellId, CellInterruption, CellOwner},
    composition::{CompositionSurface, RequestComposition},
    context::ModelPurpose,
    execution::ModelBinding,
    model::{ModelFinishReason, ModelToolCall, TextKind, ToolInput},
    operation::{RecordedOperationReply, RecordedOperationResult},
    tool_output::{
        AcceptedToolResult, DurableToolProjection, OperationProjection, StoredOperationReturn,
        StoredToolResult, ToolOutput,
    },
    tools::ToolSemantics,
};
use maka_plugin_core::{
    composition::InstanceId,
    contract::Transport,
    deployment::DeploymentRef,
    operation::{RecoveryContract, RecoveryProtocol, RecoveryRef},
};
use rusqlite::types::Value;
use std::path::Path;
use uuid::Uuid;

fn open(path: &Path) -> Connection {
    let c = Connection::open(path).unwrap();
    c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;")
        .unwrap();
    content::register_sql_functions(&c).unwrap();
    c
}

fn rows(c: &Connection, query: &str, args: impl rusqlite::Params) -> Vec<Vec<Value>> {
    let mut stmt = c.prepare(query).unwrap();
    let width = stmt.column_count();
    stmt.query_map(args, |row| (0..width).map(|i| row.get(i)).collect())
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn assert_same_tables(a: &Connection, b: &Connection, prefix: &str) {
    // Migration timing metadata is independent of the replayed payload.
    let tables_sql = "SELECT name FROM sqlite_schema WHERE type='table' AND name != '_sqlx_migrations' ORDER BY name";
    let tables = rows(a, tables_sql, []);
    assert_eq!(tables, rows(b, tables_sql, []));
    for row in tables {
        let Value::Text(name) = &row[0] else {
            unreachable!()
        };
        let select = format!("SELECT * FROM \"{name}\"");
        let columns = a.prepare(&select).unwrap().column_count();
        let order = (1..=columns)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let query = format!("{select} ORDER BY {order}");
        assert_eq!(
            rows(a, &query, []),
            rows(b, &query, []),
            "{name} at {prefix}"
        );
    }
}

fn tool_write_rows(c: &Connection) -> Vec<(String, usize)> {
    c.prepare("SELECT key, bytes FROM tool_write_attempts ORDER BY key")
        .unwrap()
        .query_map([], |row| {
            Ok((row.get(0)?, usize::try_from(row.get::<_, i64>(1)?).unwrap()))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

struct Pair {
    all: Connection,
    keys: Connection,
    dir: tempfile::TempDir,
    claim: DriverClaim,
    run: RunId,
    time: i64,
}

type ToolAttempts = Vec<(String, usize)>;

impl Pair {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (spec, blobs) = crate::store::stop_tests::spec();
        let admission = Admission::new(spec, UnixMillis(1), blobs);
        let run = admission.run();
        let (_root, store) = crate::store::stop_tests::open(&dir.path().join("claim"), true).await;
        store.admit(admission.clone()).await.unwrap();
        let claim = store.claim(run).await.unwrap();
        let all = open(&dir.path().join("all.sqlite"));
        let keys = open(&dir.path().join("keys.sqlite"));
        let migrations: Vec<_> = maka_event_log::ROOT_MIGRATIONS
            .iter()
            .chain(crate::MIGRATIONS)
            .copied()
            .collect();
        for c in [&all, &keys] {
            maka_event_log::migration::run(c, &migrations).unwrap();
            let tx = c.unchecked_transaction().unwrap();
            admit(&tx, admission.clone()).unwrap();
            tx.commit().unwrap();
            // BEFORE INSERT runs even when the UPSERT's conflict WHERE is false.
            c.execute_batch(
                "
                CREATE TEMP TABLE tool_write_attempts(key TEXT, bytes INTEGER);
                CREATE TEMP TRIGGER count_tool_write BEFORE INSERT ON main.agent_tools
                BEGIN
                    INSERT INTO tool_write_attempts VALUES(new.key, length(CAST(new.body AS BLOB)));
                END;
            ",
            )
            .unwrap();
        }
        assert_same_tables(&all, &keys, "admission");
        Self {
            all,
            keys,
            dir,
            claim,
            run,
            time: 1,
        }
    }

    fn changes(&mut self, facts: impl IntoIterator<Item = Fact>) -> Vec<Change> {
        self.time += 1;
        facts
            .into_iter()
            .enumerate()
            .map(|(i, fact)| Change {
                id: FactId::try_from(Uuid::from_u128((self.time as u128) * 1_000 + i as u128))
                    .unwrap(),
                at: UnixMillis(self.time),
                fact,
            })
            .collect()
    }

    fn commit(
        &self,
        changes: &[Change],
        contents: &[ContentBlob],
        mode: &Mode,
        expected: Option<Head>,
    ) -> (ToolAttempts, ToolAttempts) {
        let mut commits = Vec::new();
        for (force_all, c) in [(true, &self.all), (false, &self.keys)] {
            c.execute("DELETE FROM temp.tool_write_attempts", [])
                .unwrap();
            let tx = c.unchecked_transaction().unwrap();
            FORCE_ALL_TOOL_WRITES.set(force_all);
            let outcome = append(
                &tx,
                self.run,
                expected,
                changes,
                material(contents),
                mode,
                None,
            );
            FORCE_ALL_TOOL_WRITES.set(false);
            let (commit, changed) = outcome.unwrap_or_else(|err| panic!("{changes:?}: {err}"));
            assert!(changed);
            tx.commit().unwrap();
            commits.push(commit);
        }
        assert_eq!(commits[0].facts, commits[1].facts);
        assert_eq!(commits[0].head, commits[1].head);
        assert_same_tables(
            &self.all,
            &self.keys,
            &format!("revision {}", commits[0].head.revision),
        );
        (tool_write_rows(&self.all), tool_write_rows(&self.keys))
    }

    fn drive(
        &mut self,
        facts: impl IntoIterator<Item = Fact>,
        contents: &[ContentBlob],
    ) -> (ToolAttempts, ToolAttempts) {
        let changes = self.changes(facts);
        let head = Head::from(&self.view());
        self.commit(
            &changes,
            contents,
            &Mode::Driver(self.claim.clone()),
            Some(head),
        )
    }

    fn view(&self) -> RunView {
        load(&self.keys, self.run, &[], true).unwrap()
    }

    fn reopen_and_rebuild(self) {
        let Self {
            all,
            keys,
            dir,
            run,
            ..
        } = self;
        drop((all, keys));
        let all = open(&dir.path().join("all.sqlite"));
        let keys = open(&dir.path().join("keys.sqlite"));
        assert_same_tables(&all, &keys, "cold reopen");
        let rebuilt = |c: &Connection| {
            let tx = c.unchecked_transaction().unwrap();
            let head = rebuild(&tx, run).unwrap();
            tx.commit().unwrap();
            head
        };
        let head = rebuilt(&all);
        for query in [
            "SELECT run,key,pending,body FROM agent_tools ORDER BY run,key",
            "SELECT run,key,pending,body FROM agent_blockers ORDER BY run,key",
        ] {
            assert_eq!(rows(&all, query, []), rows(&keys, query, []), "{query}");
        }
        assert_eq!(catalog(&all), catalog(&keys));
        assert_eq!(head, rebuilt(&keys));
        assert_same_tables(&all, &keys, "rebuild");
    }
}

fn material(contents: &[ContentBlob]) -> AppendMaterial<'_> {
    static NO_ARTIFACTS: ArtifactBatch = ArtifactBatch::Prepared(Vec::new());
    AppendMaterial {
        contents,
        precomputed_facts: &[],
        artifacts: &NO_ARTIFACTS,
    }
}

fn model_close(attempt: ModelAttemptId) -> [Fact; 2] {
    [
        Fact::ModelClosed {
            attempt,
            outcome: Outcome::Success,
            diagnostic: None,
            usage: Default::default(),
            protocol: serde_json::json!({"finishReason": ModelFinishReason::ToolCalls}),
        },
        Fact::ModelCleanupObserved {
            attempt,
            cleanup: OperationCleanup::Confirmed,
        },
    ]
}

fn call(tool: &ToolKey, index: u64, name: &str) -> Fact {
    Fact::ModelObserved {
        attempt: tool.attempt,
        index,
        part: ModelPart::ToolCall {
            call: ModelToolCall {
                id: tool.call.clone(),
                name: name.into(),
                input: ToolInput::Json(serde_json::json!({"cmd": "printf '测'"})),
                provider_options: None,
                provider_executed: false,
            },
        },
        continuation: None,
    }
}

fn key(attempt: ModelAttemptId, call: impl Into<String>) -> ToolKey {
    ToolKey {
        attempt,
        call: call.into(),
    }
}

fn admission(tool: &ToolKey, input: &ContentBlob) -> [Fact; 2] {
    [
        Fact::ToolDecided {
            tool: tool.clone(),
            decision: ToolDecision::Approved {
                input: input.reference().clone(),
                resources: vec![],
                approval: None,
                display: Default::default(),
                semantics: ToolSemantics::Parallel,
            },
        },
        Fact::ToolAdmitted { tool: tool.clone() },
    ]
}

fn tool_return(body: StoredToolResult) -> ContentBlob {
    ContentBlob::json(&ToolReturn {
        schema_version: SCHEMA_VERSION,
        artifacts: vec![],
        body,
    })
    .unwrap()
}

fn local_return(value: serde_json::Value) -> ContentBlob {
    tool_return(StoredToolResult::from_local(
        ToolOutput::Json(value.clone()),
        None,
        DurableToolProjection::Json { value },
        false,
        BTreeSet::new(),
        None,
    ))
}

fn acceptance(body: AcceptedToolResult) -> ContentBlob {
    ContentBlob::json(&body).unwrap()
}

fn local(tool: &ToolKey, blob: &ContentBlob) -> Fact {
    Fact::LocalToolReturned {
        tool: tool.clone(),
        result: blob.reference().clone(),
        settlement: ToolSettlement::Returned,
        is_error: false,
        cell_observation: None,
    }
}

fn accept(tool: &ToolKey, blob: &ContentBlob) -> Fact {
    Fact::ToolResultAccepted {
        tool: tool.clone(),
        result: blob.reference().clone(),
        outcome: AcceptedResult::Succeeded,
    }
}

fn model_setup(pair: &mut Pair) -> (StepId, ModelAttemptId) {
    let step = StepId::new();
    let attempt = ModelAttemptId::new();
    let surface = ContentBlob::json(&CompositionSurface {
        system_prompt: None,
        sources: vec![],
        tools: vec![],
    })
    .unwrap();
    let req = RequestSpec {
        schema_version: SCHEMA_VERSION,
        step,
        composition: RequestComposition {
            surface: surface.reference().clone(),
            tool_catalog_digest: surface.reference().digest.clone(),
            dynamic_context: vec![],
            provider_options: None,
            max_output_tokens: Some(1024),
        },
        summary_repair_of: None,
        compaction_recovery: None,
        source_capture: surface.reference().clone(),
        source_digest: surface.reference().digest.clone(),
        effective_source_digest: surface.reference().digest.clone(),
        provenance: surface.reference().clone(),
        tool_contracts: None,
        projection: None,
        adjudications: vec![],
        steering: vec![],
        request: surface.reference().clone(),
        protocol: "test".into(),
        protocol_version: 1,
        recovery_contract: surface.reference().clone(),
        request_contents: vec![],
        accounting: ModelEvidence {
            binding: ModelBinding {
                connection_id: "conn".into(),
                connection_slug: "conn".into(),
                model: "test-model".into(),
            },
            model_id: "test-model".into(),
            purpose: ModelPurpose::Main,
            quote: None,
        },
    };
    let req_blob = ContentBlob::json(&req).unwrap();
    pair.drive(
        [
            Fact::StepPrepared {
                step,
                request: req_blob.reference().clone(),
                adjudications: vec![],
            },
            Fact::ModelAttemptPrepared { step, attempt },
            Fact::ModelAttemptAdmitted {
                attempt,
                upstream: serde_json::Value::Null,
            },
        ],
        &[surface, req_blob],
    );
    (step, attempt)
}

#[tokio::test]
async fn fanout_prefixes_match_and_only_dirty_tools_are_upserted() {
    let mut pair = Pair::new().await;
    let (_, attempt) = model_setup(&mut pair);
    let tools: Vec<_> = (0..64)
        .map(|i| key(attempt, format!("call-{i:02}")))
        .collect();
    for (index, tool) in tools.iter().enumerate() {
        let name = match index {
            0..34 => "Shell",
            34..49 => "ApplyPatch",
            _ => "Read",
        };
        let (all, keys) = pair.drive([call(tool, index as u64, name)], &[]);
        assert_eq!(all.len(), index + 1);
        assert_eq!(
            keys.iter().map(|(key, _)| key).collect::<Vec<_>>(),
            [&fold::tool_key(tool)]
        );
    }
    let (all, keys) = pair.drive(
        [
            Fact::ModelObserved {
                attempt,
                index: 64,
                part: ModelPart::Text {
                    text_kind: TextKind::Text,
                    text: "fan out".into(),
                    provider_options: None,
                },
                continuation: None,
            },
            Fact::ModelObserved {
                attempt,
                index: 65,
                part: ModelPart::Source {
                    source: maka_agent_facts::model::ModelSource::Url {
                        id: "one".into(),
                        url: "https://example.com/".into(),
                        title: None,
                        provider_options: None,
                    },
                    anchor: None,
                },
                continuation: None,
            },
        ],
        &[],
    );
    assert_eq!(all.len(), 64);
    assert!(keys.is_empty());
    pair.drive(model_close(attempt), &[]);

    let input = ContentBlob::json(&serde_json::json!({"path": "fixture"})).unwrap();
    let (all, keys) = pair.drive(
        tools[..2].iter().flat_map(|t| admission(t, &input)),
        std::slice::from_ref(&input),
    );
    assert_eq!(all.len(), 64);
    assert_eq!(
        keys.iter().map(|(key, _)| key.clone()).collect::<Vec<_>>(),
        tools[..2].iter().map(fold::tool_key).collect::<Vec<_>>()
    );
    pair.drive(tools[2..].iter().flat_map(|t| admission(t, &input)), &[]);

    let deployment = pair.view().spec.owner.deployment;
    let references: Vec<_> = tools[..49]
        .iter()
        .map(|tool| {
            let reference = original(deployment, Uuid::new_v4());
            let (_, writes) = pair.drive(
                [Fact::ToolOriginalBound {
                    tool: tool.clone(),
                    reference: reference.clone(),
                }],
                &[],
            );
            assert_eq!(writes.len(), 1);
            reference
        })
        .collect();

    let local_result = local_return(serde_json::json!({"output": "fixture-返回"}));
    let local_accepted = acceptance(AcceptedToolResult::Local {
        result: local_result.reference().clone(),
    });
    eprintln!(
        "kind,ordinal,all_loaded,keys_loaded,distinct_dirty,all_bytes,keys_bytes,all_upserts,keys_upserts"
    );
    let mut totals = [0usize; 5];
    for (index, tool) in tools.iter().enumerate() {
        let (facts, result, accepted) = if let Some(reference) = references.get(index) {
            let reply = returned(reference, OperationCleanup::Confirmed);
            let result = tool_return(StoredToolResult::Operation(Box::new(
                StoredOperationReturn {
                    operation: reply.clone(),
                    projection: OperationProjection::Result,
                    is_error: false,
                    loaded_tools: BTreeSet::new(),
                },
            )));
            let accepted = acceptance(AcceptedToolResult::Host {
                result: result.reference().clone(),
            });
            (
                vec![
                    Fact::OperationObserved {
                        tool: tool.clone(),
                        reply,
                    },
                    Fact::HostToolResultRecorded {
                        tool: tool.clone(),
                        reference: reference.clone(),
                        result: result.reference().clone(),
                        is_error: false,
                    },
                    accept(tool, &accepted),
                ],
                result,
                accepted,
            )
        } else {
            (
                vec![local(tool, &local_result), accept(tool, &local_accepted)],
                local_result.clone(),
                local_accepted.clone(),
            )
        };
        let changes = pair.changes(facts);
        let targets: Vec<_> = changes.iter().map(|change| &change.fact).collect();
        let loaded_all = load(&pair.all, pair.run, &targets, false)
            .unwrap()
            .tools
            .len();
        let loaded_keys = load(&pair.keys, pair.run, &targets, false)
            .unwrap()
            .tools
            .len();
        assert_eq!(loaded_all, 64 - index);
        assert_eq!(loaded_keys, loaded_all);
        let (all, keys) = pair.commit(
            &changes,
            &[result, accepted],
            &Mode::Driver(pair.claim.clone()),
            None,
        );
        assert_eq!(all.len(), loaded_all);
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].0, fold::tool_key(tool));
        let a_bytes: usize = all.iter().map(|(_, bytes)| bytes).sum();
        let b_bytes: usize = keys.iter().map(|(_, bytes)| bytes).sum();
        let counts = [loaded_keys, all.len(), keys.len(), a_bytes, b_bytes];
        for (total, count) in totals.iter_mut().zip(counts) {
            *total += count;
        }
        let distinct = keys
            .iter()
            .map(|(key, _)| key)
            .collect::<BTreeSet<_>>()
            .len();
        eprintln!(
            "T2,{index},{loaded_all},{loaded_keys},{distinct},{a_bytes},{b_bytes},{},{}",
            all.len(),
            keys.len()
        );
    }
    assert_eq!(&totals[..3], &[2080, 2080, 64]);
    eprintln!(
        "T2 total: loaded={}, all attempts={}, keys attempts={}, all bytes={}, keys bytes={}",
        totals[0], totals[1], totals[2], totals[3], totals[4]
    );
    pair.reopen_and_rebuild();
}

fn original(deployment: Uuid, operation: Uuid) -> RecoveryRef {
    RecoveryRef {
        source: DeploymentRef {
            state_domain: "a".repeat(64),
            deployment,
            revision: 1,
        },
        namespace: InstanceId(vec![Uuid::new_v4()]),
        export: "shell".into(),
        method: "run".into(),
        operation,
        fingerprint: format!("sha256-{}", "0".repeat(64)),
        contract: RecoveryContract {
            name: "shell.run".into(),
            version: 1,
            transport: Transport::Local,
            digest: format!("sha256-{}", "0".repeat(64)),
        },
        recovery: RecoveryProtocol::JournalV1,
    }
}

fn returned(reference: &RecoveryRef, cleanup: OperationCleanup) -> RecordedOperationReply {
    RecordedOperationReply {
        reference: reference.clone(),
        receipt: Receipt::Recorded {
            outcome: OperationOutcome::Returned {
                result: RecordedOperationResult::Success {
                    value: serde_json::json!({"original": true}),
                },
            },
            cleanup,
        },
    }
}

fn catalog(c: &Connection) -> (bool, bool, bool) {
    c.query_row(
        "SELECT blocked, unknown_effects, cleanup_pending FROM agent_catalog_runs",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .unwrap()
}

fn tool_row(c: &Connection, tool: &ToolKey) -> (bool, String) {
    c.query_row(
        "SELECT pending, body FROM agent_tools WHERE key=?",
        [fold::tool_key(tool)],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .unwrap()
}

#[tokio::test]
async fn ordinary_prefix_with_failed_close_rewrites_even_unnamed_tools() {
    let mut pair = Pair::new().await;
    let (_, attempt) = model_setup(&mut pair);
    let [a, b, c] = ["a", "b", "c"].map(|id| key(attempt, id));
    pair.drive(
        [&a, &b, &c]
            .into_iter()
            .enumerate()
            .map(|(i, tool)| call(tool, i as u64, "Read")),
        &[],
    );
    pair.drive(model_close(attempt), &[]);
    let result = local_return(serde_json::json!({"output": "ok"}));
    let (_, writes) = pair.drive(
        [&a, &b]
            .into_iter()
            .flat_map(|tool| admission(tool, &result)),
        std::slice::from_ref(&result),
    );
    assert_eq!(writes.len(), 2);
    let (pending, body) = tool_row(&pair.keys, &c);
    assert!(pending);

    let (all, keys) = pair.drive(
        [
            local(&a, &result),
            Fact::Blocked {
                blocker: BlockerId::new(),
                reason: BlockerKind::OriginalAdmissionUnknown { tool: b },
            },
            Fact::RunTerminated {
                terminal: Terminal::Failed,
                diagnostic: Some("original admission unknown".into()),
            },
        ],
        &[],
    );
    assert_eq!(keys, all);
    assert_eq!(tool_row(&pair.keys, &c), (false, body));
}

#[tokio::test]
async fn stopped_siblings_keep_original_outcome_and_cleanup_separate() {
    let mut pair = Pair::new().await;
    let (_, attempt) = model_setup(&mut pair);
    let [a, a2, b, c] = ["a", "a2", "b", "c"].map(|id| key(attempt, id));
    pair.drive(
        [&a, &a2, &b, &c]
            .into_iter()
            .enumerate()
            .map(|(i, t)| call(t, i as u64, "Shell")),
        &[],
    );
    pair.drive(model_close(attempt), &[]);
    let body = local_return(serde_json::json!({"output": "ok"}));
    let local_accepted = acceptance(AcceptedToolResult::Local {
        result: body.reference().clone(),
    });
    pair.drive(
        [&a, &a2, &b].into_iter().flat_map(|t| admission(t, &body)),
        std::slice::from_ref(&body),
    );
    let original = original(pair.view().spec.owner.deployment, Uuid::new_v4());
    let (_, writes) = pair.drive(
        [Fact::ToolOriginalBound {
            tool: b.clone(),
            reference: original.clone(),
        }],
        &[],
    );
    assert_eq!(writes.len(), 1);
    let evidence = pair.changes([local(&a, &body), local(&a2, &body)]);
    for (force_all, db) in [(true, &pair.all), (false, &pair.keys)] {
        let before = Head::from(&load(db, pair.run, &[], false).unwrap());
        let reader = open(&pair.dir.path().join(if force_all {
            "all.sqlite"
        } else {
            "keys.sqlite"
        }));
        // Simulate failure and rollback after SQL execution but before COMMIT.
        let tx = db.unchecked_transaction().unwrap();
        FORCE_ALL_TOOL_WRITES.set(force_all);
        let (_, changed) = append(
            &tx,
            pair.run,
            None,
            &evidence,
            material(&[]),
            &Mode::Late,
            None,
        )
        .unwrap();
        FORCE_ALL_TOOL_WRITES.set(false);
        assert!(changed);
        assert_eq!(
            Head::from(&load(&reader, pair.run, &[], false).unwrap()),
            before
        );
        for change in &evidence {
            assert!(fact(&reader, pair.run, change.id).unwrap().is_none());
        }
        tx.rollback().unwrap();
        assert_eq!(Head::from(&load(db, pair.run, &[], false).unwrap()), before);
        assert_same_tables(&pair.all, &pair.keys, "pre-COMMIT rollback");
    }
    // Commit both tracks, then discard the returned Commit as if ACK were lost.
    let _ = pair.commit(&evidence, &[], &Mode::Late, None);
    let revision = pair.view().revision;
    let new_evidence = Change::new(local(&a, &body), evidence[0].at);
    for db in [&pair.all, &pair.keys] {
        let replay = |changes: &[Change]| {
            let tx = db.unchecked_transaction().unwrap();
            let result = append(
                &tx,
                pair.run,
                None,
                changes,
                material(&[]),
                &Mode::Late,
                None,
            );
            if result.is_ok() {
                tx.commit().unwrap();
            }
            result
        };
        db.execute("DELETE FROM temp.tool_write_attempts", [])
            .unwrap();
        let fact_count = |c: &Connection| {
            c.query_row(
                "SELECT COUNT(*) FROM agent_facts WHERE run=?",
                [pair.run.to_string()],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
        };
        let before = fact_count(db);
        let (commit, changed) = replay(&evidence).unwrap();
        assert!(!changed);
        assert_eq!(commit.head.revision, revision);
        assert_eq!(
            commit.facts.iter().map(|f| f.id).collect::<Vec<_>>(),
            evidence.iter().map(|f| f.id).collect::<Vec<_>>()
        );
        assert!(matches!(
            replay(&[evidence[0].clone(), new_evidence.clone()]),
            Err(StoreError::EventConflict)
        ));
        assert!(matches!(
            replay(&[Change {
                fact: local(&b, &body),
                ..evidence[0].clone()
            }]),
            Err(StoreError::EventConflict)
        ));
        assert_eq!(
            Head::from(&load(db, pair.run, &[], false).unwrap()).revision,
            revision
        );
        assert_eq!(fact_count(db), before);
        assert!(tool_write_rows(db).is_empty());
    }

    assert_same_tables(&pair.all, &pair.keys, "idempotent replay/conflicts");
    let accepts = pair.changes([accept(&a, &local_accepted), accept(&a2, &local_accepted)]);
    let (all, keys) = pair.commit(
        &accepts,
        &[local_accepted],
        &Mode::Driver(pair.claim.clone()),
        Some(Head::from(&pair.view())),
    );
    assert_eq!(all.len(), 4);
    assert_eq!(
        keys.iter().map(|(key, _)| key.clone()).collect::<Vec<_>>(),
        [&a, &a2].map(fold::tool_key)
    );

    assert_eq!(catalog(&pair.keys), (false, false, true));
    let wait = WaitId::new();
    pair.drive(
        [Fact::WaitRegistered {
            wait,
            reason: WaitReason::Operation { tool: b.clone() },
            due_at: None,
        }],
        &[],
    );
    let stop = pair.changes([Fact::StopRequested {
        diagnostic: "fixture stop".into(),
        requester: StopRequester::User,
    }]);
    pair.commit(&stop, &[], &Mode::Control, None);
    let restart = pair.changes(admission(&c, &body));
    for db in [&pair.all, &pair.keys] {
        let tx = db.unchecked_transaction().unwrap();
        assert!(matches!(
            append(&tx, pair.run, Some(Head::from(&load(db, pair.run, &[], false).unwrap())),
                &restart, material(&[]), &Mode::Driver(pair.claim.clone()), None),
            Err(StoreError::InvalidTransition(reason)) if reason == "closed or stopped run cannot admit effects"
        ));
        tx.rollback().unwrap();
    }
    let unknown = BlockerId::new();
    let cleanup = BlockerId::new();
    pair.drive(
        [
            Fact::Blocked {
                blocker: unknown,
                reason: BlockerKind::OperationUnknown {
                    tool: b.clone(),
                    reference: original.clone(),
                },
            },
            Fact::Blocked {
                blocker: cleanup,
                reason: BlockerKind::CleanupUnconfirmed {
                    reference: original.clone(),
                },
            },
            Fact::StopAssessed {
                request: stop[0].id,
            },
        ],
        &[],
    );
    assert_eq!(catalog(&pair.keys), (true, true, true));
    assert_eq!(pair.view().stop_assessed, Some(stop[0].id));

    let mut alien = original.clone();
    alien.operation = Uuid::new_v4();
    let bad = pair.changes([Fact::OperationObserved {
        tool: b.clone(),
        reply: returned(&alien, OperationCleanup::Confirmed),
    }]);
    for db in [&pair.all, &pair.keys] {
        let tx = db.unchecked_transaction().unwrap();
        assert!(
            matches!(append(&tx, pair.run, None, &bad, material(&[]), &Mode::Late, None), Err(StoreError::InvalidTransition(reason)) if reason == "operation reply does not match the exact original reference")
        );
        tx.rollback().unwrap();
    }
    let late = pair.changes([Fact::OperationObserved {
        tool: b.clone(),
        reply: returned(&original, OperationCleanup::Unconfirmed),
    }]);
    let (all, keys) = pair.commit(&late, &[], &Mode::Late, None);
    assert_eq!(all, keys);
    let view = pair.view();
    assert_eq!(view.stop_assessed, None);
    assert_eq!(
        view.tools[&fold::tool_key(&b)].original.as_ref(),
        Some(&original)
    );
    assert_eq!(view.blockers[&unknown].resolved_by, Some(late[0].id));
    assert_eq!(view.blockers[&cleanup].resolved_by, None);

    let accepted = acceptance(AcceptedToolResult::ObservedOperation {
        reply: returned(&original, OperationCleanup::Unconfirmed),
    });
    pair.drive([accept(&b, &accepted)], &[accepted]);
    assert!(pair.view().tools[&fold::tool_key(&b)].accepted.is_some());
    assert!(tool_row(&pair.keys, &b).0);
    assert_eq!(catalog(&pair.keys), (true, false, true));
    pair.drive(
        [
            Fact::WaitCancelled {
                wait,
                diagnostic: "stopped".into(),
            },
            Fact::StopAssessed {
                request: stop[0].id,
            },
            Fact::RunTerminated {
                terminal: Terminal::Failed,
                diagnostic: Some("cleanup pending".into()),
            },
        ],
        &[],
    );
    let proof = pair.changes([Fact::OperationObserved {
        tool: b.clone(),
        reply: returned(&original, OperationCleanup::Confirmed),
    }]);
    pair.commit(&proof, &[], &Mode::Late, None);
    assert_eq!(
        pair.view().blockers[&cleanup].resolved_by,
        Some(proof[0].id)
    );
    assert!(!tool_row(&pair.keys, &b).0);
    assert_eq!(catalog(&pair.keys), (false, false, false));
    let view = pair.view();
    let c = &view.tools[&fold::tool_key(&c)];
    assert!(!c.admitted && c.original.is_none() && c.local_returned.is_none());
    pair.reopen_and_rebuild();
}

#[tokio::test]
async fn failed_cell_child_cleanup_updates_parent_pending_without_changing_body() {
    let mut pair = Pair::new().await;
    let (step, attempt) = model_setup(&mut pair);
    let parent = key(attempt, "cell-parent");
    pair.drive([call(&parent, 0, "exec")], &[]);
    pair.drive(model_close(attempt), &[]);
    let body = ContentBlob::json(&serde_json::json!({"code": "fixture"})).unwrap();
    pair.drive(admission(&parent, &body), std::slice::from_ref(&body));
    let link = AgentStepLink {
        run: pair.run,
        step,
        attempt,
    };
    let cell = CellId::for_agent(link, &parent.call);
    let child = |event| Fact::Cell { event };
    let start = Change {
        id: cell.started_fact_id(),
        at: UnixMillis(pair.time + 1),
        fact: child(CellEvent::Started {
            cell,
            owner: CellOwner::Agent {
                link,
                call: parent.call.clone(),
            },
            source: body.reference().clone(),
        }),
    };
    pair.time += 1;
    pair.commit(
        &[start],
        &[],
        &Mode::Driver(pair.claim.clone()),
        Some(Head::from(&pair.view())),
    );
    let operation = Uuid::new_v4();
    pair.drive(
        [child(CellEvent::ChildPrepared {
            cell,
            operation,
            name: "Shell".into(),
            semantics: ToolSemantics::Parallel,
            input: body.reference().clone(),
            resources: vec![],
        })],
        &[],
    );
    pair.drive(
        [
            child(CellEvent::ChildDisplayRecorded {
                cell,
                operation,
                display: Default::default(),
            }),
            child(CellEvent::ChildAdmitted { cell, operation }),
        ],
        &[],
    );
    let reference = original(pair.view().spec.owner.deployment, operation);
    pair.drive(
        [
            child(CellEvent::ChildBound {
                cell,
                operation,
                reference: reference.clone(),
            }),
            child(CellEvent::ChildObserved {
                cell,
                operation,
                reply: returned(&reference, OperationCleanup::Unconfirmed),
            }),
        ],
        &[],
    );
    let report = ContentBlob::json(&CellInterruption {
        cell,
        diagnostic: "fixture interruption".into(),
        children: pair.view().cells.remove(&cell).unwrap().children,
        prior_output: None,
    })
    .unwrap();
    pair.drive(
        [child(CellEvent::Interrupted {
            cell,
            report: report.reference().clone(),
        })],
        &[report],
    );
    pair.drive(
        [
            Fact::Blocked {
                blocker: BlockerId::new(),
                reason: BlockerKind::CodeCellRecoveryUnavailable {
                    cell: cell.to_string(),
                },
            },
            Fact::RunTerminated {
                terminal: Terminal::Failed,
                diagnostic: Some("child cleanup pending".into()),
            },
        ],
        &[],
    );
    let (pending, body) = tool_row(&pair.keys, &parent);
    assert!(pending);
    let evidence = pair.changes([child(CellEvent::ChildObserved {
        cell,
        operation,
        reply: returned(&reference, OperationCleanup::Confirmed),
    })]);
    let (all, keys) = pair.commit(&evidence, &[], &Mode::Late, None);
    assert_eq!(all, keys);
    assert_eq!(keys, [(fold::tool_key(&parent), body.len())]);
    assert_eq!(tool_row(&pair.keys, &parent), (false, body));
    pair.reopen_and_rebuild();
}
