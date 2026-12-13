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
use base64::Engine as _;
use maka_mock_ai::TurnHandle;

const COVERED_INPUT: &str = "I prefer cobalt-covered-input for this project.";
const PINNED_MEMORY: &str = "The permanent project nickname is Windmill.";
const SUMMARY_PROMPT: &str = "cobalt-fixture-compaction-prompt";
const CHECKPOINT: &str = "cobalt-reusable-checkpoint";
const PREFIX_CALL: &str = "prefix-shell";
const SUFFIX_CALL: &str = "suffix-shell";
const LATER_INPUT: &str = "cobalt-later-input";
const LATER_ANSWER: &str = "Answer produced after the checkpoint's source cut.";
const SOURCE_IMAGE: &[u8] = include_bytes!("../../../../../assets/logo.png");

struct Image;
impl ReadResource for Image {
    fn resource_type(&self) -> ResourceType {
        maka_plugin_core::contract::binary_resource_type()
    }
    fn bytes(&self) -> usize {
        SOURCE_IMAGE.len()
    }
    fn metadata(&self) -> Value {
        json!({})
    }
    fn read(&self, range: Range<usize>) -> Result<Vec<u8>, String> {
        SOURCE_IMAGE
            .get(range)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| "invalid fixture image range".into())
    }
}

struct ModelPost {
    body: Value,
    handle: TurnHandle,
}

impl ModelPost {
    fn contains(&self, text: &str) -> bool {
        self.body["messages"].to_string().contains(text)
    }

    fn has_result(&self, call_id: &str, output: &str) -> bool {
        self.body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| {
                message["role"] == "tool"
                    && message["tool_call_id"] == call_id
                    && message["content"].to_string().contains(output)
            })
    }

    fn image_url(&self) -> Option<&str> {
        self.body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|message| message["content"].as_array().into_iter().flatten())
            .find_map(|part| part["image_url"]["url"].as_str())
    }

    fn assert_normalized_image(&self) {
        let url = self
            .image_url()
            .expect("model should receive the attached image");
        let encoded = url.strip_prefix("data:image/png;base64,").unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap();
        let dimensions = |offset| u32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap());
        assert_eq!((dimensions(16), dimensions(20)), (96, 96));
    }

    fn shell(self, call_id: &str, command: &str, input_tokens: u64) {
        self.handle.send_plan(
            TurnPlan::new()
                .with_response_id("mainline")
                .push_tool_call(
                    call_id,
                    "Shell",
                    json!({"command": command, "login": false}),
                )
                .with_usage(Usage::new(input_tokens, 10))
                .finish(FinishReason::ToolCalls),
        );
    }

    fn finish(self, text: &str) {
        self.finish_with_usage(text, 100);
    }

    fn finish_with_usage(self, text: &str, input_tokens: u64) {
        self.handle.send_plan(
            TurnPlan::new()
                .with_response_id("mainline")
                .push_text(text)
                .with_usage(Usage::new(input_tokens, 10))
                .finish(FinishReason::Stop),
        );
    }
}

async fn next_post(posts: &mut mpsc::Receiver<TurnHandle>, phase: &str) -> ModelPost {
    let handle = tokio::time::timeout(Duration::from_secs(20), posts.recv())
        .await
        .unwrap_or_else(|_| panic!("model request missing during {phase}"))
        .unwrap();
    ModelPost {
        body: handle.request.raw_body.clone(),
        handle,
    }
}

async fn set_global_memory(client: &Client, enabled: bool) {
    let preferences = call(
        client,
        "settings",
        "assistantPreferences",
        json!({}),
        Attachments::new(),
    )
    .await;
    let updated = call(
        client,
        "settings",
        "updateAssistantPreferences",
        json!({
            "expectedRevision":preferences["revision"],
            "mutation":{"kind":"memory","value":{"enabled":enabled,"agentReadEnabled":enabled}}
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(updated["kind"], "committed", "{updated}");
}

async fn enable_memory(client: &Client, session: &str, explicit: bool) -> Option<Value> {
    set_global_memory(client, true).await;
    let personal = json!({"kind":"personal"});
    let saved = call(
        client,
        "agent",
        "changeMemory",
        json!({
            "scope":personal,"edit":{"kind":"create","body":PINNED_MEMORY}
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(saved["kind"], "saved", "{saved}");
    let pinned = call(
        client,
        "agent",
        "changeMemory",
        json!({
            "scope":personal,"edit":{"kind":"set_always","id":saved["id"],
                "expectedRevision":saved["revision"],"always":true}
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(pinned["kind"], "saved", "{pinned}");
    if !explicit {
        return None;
    }
    let grant = call(
        client,
        "agent",
        "setAutomaticMemory",
        json!({
            "sessionId":session,"enabled":true
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(grant["enabled"], true, "{grant}");
    Some(grant)
}

async fn settled_receipt(client: &Client, session: &str, source_gap: bool) -> Value {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let status = call(
                client,
                "agent",
                "automaticMemory",
                json!({"sessionId":session}),
                Attachments::new(),
            )
            .await;
            let receipts = status["receipts"].as_array().unwrap();
            if status["pendingThrough"].is_null()
                && let Some(receipt) = receipts.iter().find(|r| {
                    r["operationId"].is_string() && (!source_gap || r["outcome"]["kind"] == "saved")
                })
            {
                if source_gap {
                    let failed: Vec<_> = receipts
                        .iter()
                        .filter(|r| r["outcome"]["kind"] == "failed")
                        .collect();
                    assert_eq!(failed.len(), 1, "{status}");
                    assert_eq!(failed[0]["attempts"], 2, "{status}");
                    assert_eq!(
                        failed[0]["outcome"]["reason"],
                        "automatic memory original user evidence is unavailable",
                        "{status}"
                    );
                    assert!(
                        receipt["throughSequence"].as_u64().unwrap()
                            <= failed[0]["afterSequence"].as_u64().unwrap(),
                        "{status}"
                    );
                } else {
                    assert_eq!(
                        status["settledThrough"], receipt["throughSequence"],
                        "{status}"
                    );
                }
                assert_eq!(receipt["attempts"], 1, "{status}");
                break receipt.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("automatic compaction memory did not settle")
}

async fn verify_saved_evidence(client: &Client, session: &str, original: u64, receipt: &Value) {
    assert_eq!(receipt["outcome"]["kind"], "saved", "{receipt}");
    let results = receipt["result"]["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "{receipt}");
    let scope = json!({"kind":"project","sessionId":session});
    let record = call(
        client,
        "agent",
        "memory",
        json!({
            "scope":scope,"id":results[0]["id"]
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(record["body"], COVERED_INPUT, "{record}");
    let evidence = call(
        client,
        "agent",
        "memoryEvidence",
        json!({
            "scope":scope,"id":record["id"],"assertion":record["assertion"],"limit":2
        }),
        Attachments::new(),
    )
    .await;
    let evidence = evidence["evidence"].as_array().unwrap();
    assert_eq!(evidence.len(), 1);
    let source = &evidence[0]["source"];
    assert_eq!(source["kind"], "conversation", "{source}");
    assert_eq!(source["operationId"], receipt["operationId"], "{source}");
    assert_eq!(source["reference"]["quote"], COVERED_INPUT, "{source}");
    assert_eq!(source["reference"]["sessionId"], session, "{source}");
    assert_eq!(source["reference"]["sequence"], original, "{source}");
    let through = receipt["throughSequence"].as_u64().unwrap();
    assert!(
        receipt["afterSequence"].as_u64().unwrap() < original && original <= through,
        "{receipt}"
    );
}

async fn verify_offline_opt_out(client: &Client, sandbox: &Sandbox, connection: &Value) {
    let workspace = sandbox.directory.path().join("opt-out");
    let offline = sandbox.directory.path().join("offline");
    tokio::fs::create_dir(&workspace).await.unwrap();
    let agent =
        |method: &'static str, input| call(client, "agent", method, input, Attachments::new());
    let created = agent("create", json!({
        "title":"Offline opt-out","automaticTitle":false,"labels":[],
        "workspace":{"kind":"directory","path":workspace},
        "backend":{"kind":"model","connectionId":connection,"modelId":"gpt-4.1","thinkingLevel":null}
    })).await;
    let session = &created["session"]["id"];
    let read = || agent("automaticMemory", json!({"sessionId":session}));
    let inherited = read().await;
    assert_eq!(inherited["enabled"], true, "{inherited}");
    assert_eq!(inherited["epoch"], 0, "{inherited}");
    tokio::fs::rename(&workspace, &offline).await.unwrap();
    let disabled = agent(
        "setAutomaticMemory",
        json!({"sessionId":session,"enabled":false}),
    )
    .await;
    tokio::fs::rename(&offline, &workspace).await.unwrap();
    assert_eq!(disabled["enabled"], false, "{disabled}");
    assert_eq!(disabled["epoch"], 1, "{disabled}");
    assert_eq!(read().await, disabled);
}

async fn verify_memory_sections(
    client: &Client,
    workspace: &std::path::Path,
    session: &str,
    connection: &Value,
    requests: &mut mpsc::Receiver<TurnHandle>,
) {
    let agent =
        |method: &'static str, input| call(client, "agent", method, input, Attachments::new());
    let directory = agent("projects", json!({"kind":"directory","path":workspace})).await;
    assert_eq!(directory["kind"], "directory", "{directory}");
    let project = if directory["location"]["project"].is_null() {
        let added = agent(
            "project",
            json!({"kind":"register","path":workspace,"expected":null}),
        )
        .await;
        assert_eq!(added["kind"], "committed", "{added}");
        added["project"].clone()
    } else {
        directory["location"]["project"].clone()
    };
    let scope = json!({"kind":"registered_project","projectId":project["reference"]["id"],"path":project["path"]});
    let edit = |edit: Value| agent("changeMemory", json!({"scope":scope,"edit":edit}));
    let page = |section: &str, after: &Value| {
        agent(
            "memorySection",
            json!({"scope":scope,"section":section,"limit":1,"after":after}),
        )
    };
    let pair = async |section: &str, mut expected: [(&Value, &str); 2]| {
        expected.sort_by_key(|(id, _)| id.as_str().unwrap());
        let first = page(section, &Value::Null).await;
        assert_eq!(first["next"], *expected[0].0, "{first}");
        let second = page(section, &first["next"]).await;
        assert!(second["next"].is_null(), "{second}");
        for (response, (id, mode)) in [first, second].iter().zip(expected) {
            assert_eq!(
                response["records"].as_array().unwrap().len(),
                1,
                "{response}"
            );
            assert_eq!(response["records"][0]["id"], *id, "{response}");
            assert_eq!(response["records"][0]["mode"], mode, "{response}");
        }
    };

    let automatic = page("automatic", &Value::Null).await;
    let extracted = &automatic["records"][0];
    assert_eq!(extracted["body"], COVERED_INPUT, "{automatic}");
    assert_eq!(extracted["mode"], "auto_recall");
    let pin = edit(json!({"kind":"create_always","body":"Run fmt."})).await;
    assert_eq!(pin["kind"], "saved", "{pin}");
    let pinned = page("always", &Value::Null).await;
    assert_eq!(pinned["records"][0]["id"], pin["id"], "{pinned}");
    assert_eq!(pinned["records"][0]["mode"], "user_always");
    assert!(pinned["next"].is_null(), "{pinned}");
    let moved = edit(json!({"kind":"set_always","id":pin["id"],
        "expectedRevision":pin["revision"],"always":false}))
    .await;
    assert_eq!(moved["kind"], "saved", "{moved}");
    assert_eq!(page("always", &Value::Null).await["records"], json!([]));
    pair(
        "automatic",
        [
            (&extracted["id"], "auto_recall"),
            (&pin["id"], "user_recall"),
        ],
    )
    .await;

    let duplicate = edit(json!({"kind":"create_always","body":"Run fmt."})).await;
    assert_eq!(duplicate["kind"], "evidence_added", "{duplicate}");
    assert_eq!(duplicate["id"], pin["id"]);
    let promoted = edit(json!({"kind":"set_always","id":extracted["id"],
        "expectedRevision":extracted["revision"],"always":true}))
    .await;
    assert_eq!(promoted["kind"], "saved", "{promoted}");
    pair(
        "always",
        [
            (&extracted["id"], "user_always"),
            (&pin["id"], "user_always"),
        ],
    )
    .await;
    assert_eq!(page("automatic", &Value::Null).await["records"], json!([]));
    let deleted = edit(json!({"kind":"delete","id":pin["id"],
        "expectedRevision":duplicate["revision"]}))
    .await;
    assert_eq!(deleted["kind"], "deleted", "{deleted}");
    let repeated = edit(json!({"kind":"create_always","body":"Run fmt."})).await;
    assert_eq!(repeated["kind"], "suppressed", "{repeated}");

    let replacement = "I prefer teal-covered-input for this project.";
    let model = json!({"connectionId":connection,"modelId":"gpt-4.1"});
    let resolutions = [
        json!({"model":model}),
        json!({"sessionId":session,"model":model}),
    ];
    let proposal = |resolution: &Value| {
        json!({
            "scope":scope,"edit":{"kind":"create_always","body":replacement},
            "resolution":resolution
        })
    };
    for resolution in &resolutions {
        let propose = agent("changeMemory", proposal(resolution));
        let (skipped, ()) = tokio::join!(propose, async {
            let post = next_post(
                requests,
                "compare the suggested pin with the protected memory",
            )
            .await;
            assert!(
                post.contains(COVERED_INPUT) && post.contains(replacement),
                "{}",
                post.body
            );
            post.finish(r#"[[{"relation":"conflict","replacement_quote":null}]]"#);
        });
        assert_eq!(skipped, json!({"kind":"skipped_conflict"}));
    }
    set_global_memory(client, false).await;
    for resolution in &resolutions {
        let mut mutation = client
            .call(
                "agent",
                "changeMemory".into(),
                proposal(resolution),
                Attachments::new(),
            )
            .await
            .unwrap();
        mutation.start().await.unwrap();
        assert!(matches!(
            mutation.receive().await.unwrap(),
            Reply::Prepared { .. }
        ));
        let terminal = tokio::select! {
            reply = mutation.confirm(json!({"purpose":"memory-consent"})) => reply.unwrap(),
            _ = requests.recv() => panic!("memory disabled but provider called for {resolution}"),
        };
        terminal.cleanup().unwrap().as_ref().unwrap();
        let Reply::Mutation { reply, .. } = terminal else {
            panic!("unexpected reply for {resolution}: {terminal:?}");
        };
        match reply.receipt {
            Receipt::Recorded {
                outcome:
                    OperationOutcome::Returned {
                        result: OperationResult::Failure { diagnostic },
                    },
                cleanup: OperationCleanup::Confirmed,
            } => assert!(diagnostic.contains("agent_memory_disabled"), "{diagnostic}"),
            other => panic!("expected memory consent failure for {resolution}: {other:?}"),
        }
    }
    let original = page("always", &Value::Null).await;
    assert_eq!(original["records"][0]["id"], extracted["id"]);
    assert_eq!(original["records"][0]["revision"], promoted["revision"]);
    assert_eq!(original["records"][0]["body"], COVERED_INPUT);
    assert!(original["next"].is_null(), "{original}");
    assert_eq!(page("automatic", &Value::Null).await["records"], json!([]));
    let corrected = edit(json!({"kind":"correct","id":extracted["id"],
        "expectedRevision":promoted["revision"],"body":replacement}))
    .await;
    assert_eq!(corrected["kind"], "saved", "{corrected}");
    let current = page("always", &Value::Null).await;
    assert_eq!(current["records"][0]["id"], extracted["id"], "{current}");
    assert_eq!(current["records"][0]["body"], replacement);
    assert!(current["next"].is_null(), "{current}");
}

async fn verify_cross_run_cut(
    sandbox: &Sandbox,
    session: &str,
    producer: &Value,
    adopter: &Value,
    through: u64,
) {
    let inspection = inspect_session(sandbox, session).await;
    let adopted = inspection["facts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| &row["item"])
        .find(|item| {
            item["recorded"]["run"] == *adopter
                && item["recorded"]["fact"]["kind"] == "context_compacted"
        })
        .unwrap();
    assert!(
        through < adopted["admissionSequence"].as_u64().unwrap(),
        "{adopted}"
    );
    let digest = adopted["recorded"]["fact"]["baseline"]["digest"]
        .as_str()
        .unwrap()
        .to_owned();
    let path = sandbox.root.join("runtime-rust.sqlite");
    let checkpoint: maka_agent_facts::context::CompactedContext =
        tokio::task::spawn_blocking(move || {
            let db = rusqlite::Connection::open_with_flags(
                path,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            let bytes = maka_event_log::content::read(&db, &digest)
                .unwrap()
                .unwrap();
            serde_json::from_slice(&bytes).unwrap()
        })
        .await
        .unwrap();
    assert_eq!(through, checkpoint.checkpoint.covered_through);
    assert_eq!(
        checkpoint.summary_origin.unwrap().run.to_string(),
        producer.as_str().unwrap()
    );
}

async fn remove_source_pin(sandbox: &Sandbox, session: &str, message: &Value) {
    let path = sandbox.root.join("runtime-rust.sqlite");
    let message = message.as_str().unwrap().to_owned();
    let session_id = session.to_owned();
    tokio::task::spawn_blocking(move || {
        let db = rusqlite::Connection::open(path).unwrap();
        let removed = db
            .execute(
                "DELETE FROM agent_queue_content_pins WHERE (session,request,content_id) IN (
             SELECT q.session,q.request,b.id FROM agent_queue_items q JOIN contents b
             ON b.content_sha256=q.entry_json->>'$.request.source.digest'
             WHERE q.session=? AND q.message=?)",
                rusqlite::params![session_id, message],
            )
            .unwrap();
        assert_eq!(removed, 1);
    })
    .await
    .unwrap();
}

async fn finish_summary_with_index_fault(sandbox: &Sandbox, session: &str, summary: ModelPost) {
    let path = sandbox.root.join("runtime-rust.sqlite");
    let session = session.to_owned();
    tokio::task::spawn_blocking(move || {
        use rusqlite::OptionalExtension;
        let db = rusqlite::Connection::open(path).unwrap();
        let index: String = db.query_row(
            "SELECT sql FROM sqlite_schema WHERE name='agent_recall_visible_order'", [], |row| row.get(0)
        ).unwrap();
        db.execute_batch("DROP INDEX agent_recall_visible_order").unwrap();
        summary.finish(CHECKPOINT);
        let start = std::time::Instant::now();
        loop {
            let state = db.query_row(
                "SELECT s.claimed,s.attempts,s.work_operation IS NULL,s.retry_at>f.at
                 FROM agent_memory_automatic_sessions s JOIN agent_facts f ON f.id=s.pending_route->>'$.checkpoint.id'
                 WHERE s.session=? AND s.pending_through IS NOT NULL", [&session],
                |row| Ok((row.get::<_, bool>(0)?,row.get::<_, u32>(1)?,row.get::<_, bool>(2)?,row.get::<_, bool>(3)?)),
            ).optional().unwrap();
            if let Some((claimed, attempts, no_operation, deferred)) = state {
                assert_eq!((claimed, attempts, no_operation), (false, 0, true));
                if deferred { break; }
            }
            assert!(start.elapsed() < Duration::from_secs(15), "pending checkpoint was never deferred");
            std::thread::sleep(Duration::from_millis(25));
        }
        db.execute_batch(&index).unwrap();
    }).await.unwrap();
}

async fn verify_claimed_database_failure(
    sandbox: &Sandbox,
    client: &Client,
    session: &str,
    proposal: ModelPost,
) {
    let path = sandbox.root.join("runtime-rust.sqlite");
    tokio::task::spawn_blocking(move || {
        let db = rusqlite::Connection::open(path).unwrap();
        db.execute_batch("DROP TABLE agent_recall_gaps").unwrap();
    })
    .await
    .unwrap();
    proposal.finish(r#"{"candidates":[]}"#);
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let status = call(
                client,
                "agent",
                "automaticMemory",
                json!({"sessionId":session}),
                Attachments::new(),
            )
            .await;
            if let Some(row) = status["receipts"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["operationId"].is_string())
            {
                assert_eq!(row["outcome"]["kind"], "failed", "{status}");
                assert_eq!(
                    row["outcome"]["reason"], "automatic memory infrastructure unavailable",
                    "{status}"
                );
                assert_eq!(row["attempts"], 2, "{status}");
                assert_eq!(status["settledThrough"], row["throughSequence"], "{status}");
                assert!(status["pendingThrough"].is_null(), "{status}");
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("database failure did not settle the active claim");
}

enum DatabaseFault {
    BeforeClaim,
    AfterClaim,
}

enum Scenario {
    GlobalMemoryOff,
    UnreadableSource,
    DatabaseFailure(DatabaseFault),
    WithinRun { image: bool },
    LaterRun,
    ToolRequested,
    CancelAfterAdoption,
}

async fn exercise(scenario: Scenario) {
    let sandbox = Sandbox::new().await.unwrap();
    let mut server = MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![ModelEntry::simple("gpt-4.1")],
            ..Default::default()
        })
        .interactive_filtered(16, |req, _| {
            assert_eq!(req.protocol, Protocol::OpenaiChatCompletions);
            let messages = req.raw_body["messages"].to_string();
            if ![COVERED_INPUT, SUMMARY_PROMPT, CHECKPOINT, LATER_INPUT]
                .iter()
                .any(|marker| messages.contains(marker))
            {
                Some(
                    TurnPlan::new()
                        .with_response_id("mainline")
                        .push_text("Ready.")
                        .with_usage(Usage::new(100, 10))
                        .finish(FinishReason::Stop),
                )
            } else {
                None
            }
        })
        .start()
        .await
        .unwrap();
    let base = server.base_url();
    let mut requests = server.take_interactive_rx().unwrap();
    let mut host = Host::spawn(&sandbox).unwrap();
    let result = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(100), async {
        let (mut client, _) = host.ready().await.unwrap();
        let catalog = call(&client, "settings", "connections", json!({"kind":"start"}), Attachments::new()).await;
        assert_eq!(catalog["kind"], "ready");
        let created = call(&client, "settings", "create", json!({
            "expectedCatalogRevision":catalog["revision"], "connection":{
                "slug":"background-compaction", "name":"Background compaction loopback",
                "provider":{"packageId":"maka.providers","entryId":"maka.providers","scope":"profile","name":"openai-compatible"},
                "configuration":{"baseUrl":base},"enabled":true,"enabledModelIds":["gpt-4.1"],
                "modelOverrides":{"gpt-4.1":{
                    "codeMode":false,"apiProtocol":"openai-chat-completions","contextWindow":60_000,"inputLimit":60_000,
                    "vision":true,"imageInput":{"mimeTypes":["image/png"],"maxWidth":96,"maxHeight":96}
                }}
            }
        }), Attachments::new()).await;
        assert_eq!(created["kind"], "committed", "{created}");
        let connection = &created["connection"]["connectionId"];
        let detail = call(&client, "settings", "connection", json!({"connectionId":connection}), Attachments::new()).await;
        let secret: Arc<dyn ReadResource> = Arc::new(FixtureKey);
        let saved = call(&client, "settings", "saveCredential",
            json!({"expected":detail["target"],"expectedCredential":null}),
            Attachments::from([("secret".into(), secret)]),
        ).await;
        assert_eq!(saved["kind"], "saved", "{saved}");
        let cancel_after_adoption = matches!(scenario, Scenario::CancelAfterAdoption);
        let source_gap = matches!(scenario, Scenario::UnreadableSource);
        let expect_extraction = matches!(scenario, Scenario::DatabaseFailure(_)) || source_gap || cancel_after_adoption || matches!(scenario, Scenario::WithinRun { image: false } | Scenario::LaterRun);
        let global_off = matches!(scenario, Scenario::GlobalMemoryOff);
        let enable_automatic = expect_extraction || global_off || matches!(scenario, Scenario::ToolRequested);
        let created = call(&client, "agent", "create", json!({
            "title":"Background compaction","automaticTitle":false,"labels":[],"tools":(!enable_automatic).then_some(["Shell"]),
            "workspace":{"kind":"directory","path":sandbox.workspace},
            "backend":{"kind":"model","connectionId":connection,"modelId":"gpt-4.1","thinkingLevel":null}
        }), Attachments::new()).await;
        assert_eq!(created["kind"], "created", "{created}");
        let session = created["session"]["id"].as_str().unwrap();
        let metadata = call(&client, "agent", "compactionPrompt", json!({"sessionId":session}), Attachments::new()).await;
        let updated = call(&client, "agent", "setCompactionPrompt", json!({
            "sessionId":session,"expectedRevision":metadata["revision"],"prompt":SUMMARY_PROMPT
        }), Attachments::new()).await;
        assert_eq!(updated["kind"], "committed", "{updated}");
        let explicit = matches!(scenario, Scenario::LaterRun | Scenario::ToolRequested | Scenario::GlobalMemoryOff);
        let grant = if enable_automatic { enable_memory(&client, session, explicit).await } else { None };
        let disabled_status = if global_off {
            set_global_memory(&client, false).await;
            let status = call(&client, "agent", "automaticMemory", json!({"sessionId":session}), Attachments::new()).await;
            assert_eq!(status["enabled"], false, "{status}");
            Some(status)
        } else { None };
        if source_gap {
            let earlier = call(&client, "agent", "send", json!({
                "sessionId":session, "message":COVERED_INPUT, "delivery":"queue",
            }), Attachments::new()).await;
            next_post(&mut requests, "first readable turn").await.finish("Earlier turn finished.");
            work(&client, session, json!({"kind":"message","messageId":earlier["messageId"]}), Some("completed")).await;
        }
        let project = json!({"kind":"project","sessionId":session});
        let prior_memory = if cancel_after_adoption {
            let saved = call(&client, "agent", "changeMemory", json!({
                "scope":project,"edit":{"kind":"create","body":COVERED_INPUT}
            }), Attachments::new()).await;
            assert_eq!(saved["kind"], "saved", "{saved}");
            Some(saved)
        } else { None };
        let image = matches!(scenario, Scenario::WithinRun { image: true });
        let attachments = if image {
            let payload: Arc<dyn ReadResource> = Arc::new(Image);
            let upload = call(&client, "agent", "uploadAttachment", json!({
                "sessionId":session,"name":"checkpoint-input.png","bytes":SOURCE_IMAGE.len(),
                "digest":maka_agent_facts::artifact::content_digest(SOURCE_IMAGE),
            }), Attachments::from([("file".into(), payload)])).await;
            assert_eq!(upload["kind"], "uploaded", "{upload}");
            vec![upload["attachment"]["id"].clone()]
        } else {
            vec![]
        };
        let text = if source_gap { format!("{COVERED_INPUT} Later inaccessible evidence.") } else { COVERED_INPUT.to_owned() };
        let sent = call(&client, "agent", "send", json!({
            "sessionId":session,"message":text,"attachments":attachments,"delivery":"queue",
        }), Attachments::new()).await;
        assert!(matches!(sent["kind"].as_str(), Some("started" | "queued")), "{sent}");
        let mut target = json!({"kind":"message","messageId":sent["messageId"]});

        let first = next_post(&mut requests, "the initial Main").await;
        assert!(first.contains(COVERED_INPUT) && !first.contains(SUMMARY_PROMPT), "{}", first.body);
        if expect_extraction {
            assert_eq!(first.body["messages"].to_string().matches(PINNED_MEMORY).count(), 1);
        }
        if image {
            first.assert_normalized_image();
        }
        let first = if matches!(scenario, Scenario::ToolRequested) {
            first.handle.reply_tool_call("discover-compact", "tool_search", json!({"query":"CompactContext","limit":1}));
            let main = next_post(&mut requests, "CompactContext discovery").await;
            assert!(main.has_result("discover-compact", "CompactContext"), "{}", main.body);
            assert!(main.body["tools"].as_array().unwrap().iter().any(|tool| tool["function"]["name"] == "CompactContext"));
            main
        } else { first };
        // The fixture calibrates the next estimate into the background band
        // below the 51,000-token adoption threshold of a 60,000-token model.
        first.shell(PREFIX_CALL, "printf covered-tool-output", 46_000);
        let first_post = next_post(&mut requests, "the background summary or concurrent Main").await;
        let second_post = next_post(&mut requests, "overlap with the still-unanswered first request").await;
        let (summary, main) = if first_post.contains(SUMMARY_PROMPT) {
            (first_post, second_post)
        } else {
            (second_post, first_post)
        };
        assert!(summary.contains(SUMMARY_PROMPT) && summary.contains(COVERED_INPUT), "{}", summary.body);
        assert!(summary.has_result(PREFIX_CALL, "covered-tool-output"), "{}", summary.body);
        assert!(main.contains(COVERED_INPUT), "{}", main.body);
        assert!(!main.contains(SUMMARY_PROMPT) && !main.contains(CHECKPOINT), "{}", main.body);
        assert!(main.has_result(PREFIX_CALL, "covered-tool-output"), "{}", main.body);
        if image {
            summary.assert_normalized_image();
            main.assert_normalized_image();
        }

        let observed = call(&client, "agent", "observe", json!({"sessionId":session}), Attachments::new()).await;
        assert_eq!(observed["compacting"], Value::Null, "{observed}");
        let history_input = json!({"sessionId":session,"position":{"kind":"start"},"view":"conversation"});
        let history = call(&client, "agent", "history", history_input, Attachments::new()).await;
        assert_eq!(history["kind"], "ready", "{history}");
        let user = history["chunks"].as_array().unwrap().iter().find(|chunk| chunk["role"] == "user").unwrap();
        let original_sequence = user["position"]["sequence"].as_u64().unwrap();
        assert!(!history["chunks"].as_array().unwrap().iter().any(|chunk| chunk["role"] == "compaction"), "{history}");
        let history_tail = json!({"sessionId":session,"position":{"kind":"tail"},"view":"conversation"});

        let effect = sandbox.workspace.join("compaction-effects.log");
        let earlier_run = match scenario {
            Scenario::WithinRun { .. } | Scenario::CancelAfterAdoption | Scenario::UnreadableSource | Scenario::DatabaseFailure(_) | Scenario::GlobalMemoryOff => {
                main.shell(
                    SUFFIX_CALL,
                    "printf 'during-summary\\n' >> compaction-effects.log && printf post-checkpoint-output",
                    52_000,
                );
                tokio::time::timeout(Duration::from_secs(15), async {
                    loop {
                        if let Ok(output) = tokio::fs::read_to_string(&effect).await {
                            assert_eq!(output, "during-summary\n");
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                }).await.expect("the real Shell call must run before the Summary response");
                tokio::time::timeout(Duration::from_secs(15), async {
                    loop {
                        let observed = call(&client, "agent", "observe", json!({"sessionId":session}), Attachments::new()).await;
                        if observed["compacting"].is_object() {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                }).await.expect("the hard threshold must expose a wait for the unfinished Summary");
                if source_gap {
                    remove_source_pin(&sandbox, session, &sent["messageId"]).await;
                }
                if matches!(scenario, Scenario::DatabaseFailure(DatabaseFault::BeforeClaim)) {
                    finish_summary_with_index_fault(&sandbox, session, summary).await;
                } else {
                    summary.finish(CHECKPOINT);
                }
                None
            }
            Scenario::ToolRequested | Scenario::LaterRun => {
                summary.finish(CHECKPOINT);
                tokio::time::timeout(Duration::from_secs(15), async {
                    loop {
                        let observed = call(&client, "agent", "observe", json!({"sessionId":session}), Attachments::new()).await;
                        let trace = call(&client, "agent", "historyRequests", json!({
                            "sessionId":session,"through":observed["through"],"position":user["position"]
                        }), Attachments::new()).await;
                        if trace["requests"].as_array().unwrap().iter().any(|request|
                            request["purpose"] == "summary" && request["finished"]["outcome"] == "success" && request["finished"]["modelTimeMs"].as_u64().is_some()
                        ) {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                }).await.expect("the background checkpoint must finish while Main is still open");
                if matches!(scenario, Scenario::ToolRequested) {
                    main.handle.send_plan(TurnPlan::new()
                        .push_tool_call("manual-checkpoint", "CompactContext", json!({}))
                        .with_usage(Usage::new(100, 10))
                        .finish(FinishReason::ToolCalls));
                    None
                } else {
                    main.finish_with_usage(LATER_ANSWER, 46_000);
                    let completed = work(&client, session, target, Some("completed")).await;
                    let history = call(&client, "agent", "history", history_tail.clone(), Attachments::new()).await;
                    assert!(!history["chunks"].as_array().unwrap().iter().any(|chunk| chunk["role"] == "compaction"), "{history}");
                    let before_adoption = call(&client, "agent", "automaticMemory", json!({"sessionId":session}), Attachments::new()).await;
                    assert_eq!(grant.as_ref(), Some(&before_adoption), "the unadopted Summary registered work");
                    let sent = call(&client, "agent", "send", json!({
                        "sessionId":session,"message":format!("{LATER_INPUT} {}", "x".repeat(18_000)),"delivery":"queue",
                    }), Attachments::new()).await;
                    assert!(matches!(sent["kind"].as_str(), Some("started" | "queued")), "{sent}");
                    target = json!({"kind":"message","messageId":sent["messageId"]});
                    Some(completed["execution"]["runId"].clone())
                }
            }
        };

        let first = next_post(&mut requests, "checkpoint adoption or extraction").await;
        let (compacted, proposal) = if expect_extraction {
            let second = next_post(&mut requests, "foreground and extraction both in flight").await;
            let (compacted, proposal) = if first.contains(CHECKPOINT) { (first, second) } else { (second, first) };
            let input: Value = serde_json::from_str(proposal.body["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap()).unwrap();
            assert_eq!(input["sources"], json!([COVERED_INPUT]), "{input}");
            assert_eq!(compacted.body["messages"].to_string().matches(PINNED_MEMORY).count(), 1);
            (compacted, Some(proposal))
        } else {
            (first, None)
        };
        assert!(compacted.contains(CHECKPOINT), "{}", compacted.body);
        match scenario {
            Scenario::WithinRun { .. } | Scenario::CancelAfterAdoption | Scenario::UnreadableSource | Scenario::DatabaseFailure(_) | Scenario::GlobalMemoryOff => {
                assert!(compacted.has_result(SUFFIX_CALL, "post-checkpoint-output"), "{}", compacted.body);
                assert_eq!(tokio::fs::read_to_string(effect).await.unwrap(), "during-summary\n");
            }
            Scenario::ToolRequested => {
                let status = call(&client, "agent", "automaticMemory", json!({"sessionId":session}), Attachments::new()).await;
                assert_eq!(Some(status), grant, "tool-requested adoption registered automatic extraction");
            }
            Scenario::LaterRun => {
                assert!(compacted.contains(LATER_ANSWER) && compacted.contains(LATER_INPUT), "{}", compacted.body);
            }
        }
        assert!(!compacted.contains(COVERED_INPUT) && !compacted.contains(PREFIX_CALL), "{}", compacted.body);
        assert!(compacted.image_url().is_none(), "the covered image must not replay");
        let observed = call(&client, "agent", "observe", json!({"sessionId":session}), Attachments::new()).await;
        assert_eq!(observed["compacting"], Value::Null, "{observed}");
        let terminal = if cancel_after_adoption {
            compacted.handle.send_plan(TurnPlan::stall().with_close_connection(true));
            let stopped = call(&client, "agent", "stop", json!({
                "sessionId":session,"runId":observed["latestRunId"]
            }), Attachments::new()).await;
            assert_eq!(stopped["requested"], true, "{stopped}");
            "cancelled"
        } else {
            compacted.finish("Compacted Main finished.");
            "completed"
        };
        let finished = work(&client, session, target, Some(terminal)).await;
        if matches!(scenario, Scenario::DatabaseFailure(DatabaseFault::AfterClaim)) {
            verify_claimed_database_failure(&sandbox, &client, session, proposal.unwrap()).await;
            host.quit(&mut client).await.unwrap();
            return;
        }
        let through = if let Some(proposal) = proposal {
            proposal.finish(&json!({"candidates":[
                {"body":COVERED_INPUT,"source":0,"quote":COVERED_INPUT},
                {"body":CHECKPOINT,"source":0,"quote":CHECKPOINT}
            ]}).to_string());
            let audit = next_post(&mut requests, "audit of the grounded user evidence").await;
            let input: Value = serde_json::from_str(audit.body["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap()).unwrap();
            assert_eq!(input["sources"], json!({"0":COVERED_INPUT}), "{input}");
            assert_eq!(input["candidates"].as_array().unwrap().len(), 1, "{input}");
            if let Some(saved) = &prior_memory {
                let deleted = call(&client, "agent", "changeMemory", json!({
                    "scope":project,"edit":{"kind":"delete","id":saved["id"],"expectedRevision":saved["revision"]}
                }), Attachments::new()).await;
                assert_eq!(deleted["kind"], "deleted", "{deleted}");
            }
            audit.finish(r#"{"verdicts":["incidental"]}"#);
            let receipt = settled_receipt(&client, session, source_gap).await;
            if cancel_after_adoption {
                assert_eq!(receipt["outcome"]["kind"], "empty", "{receipt}");
                assert_eq!(receipt["result"]["results"], json!([{"kind":"suppressed"}]), "{receipt}");
                let records = call(&client, "agent", "memories", json!({"scope":project,"limit":2}), Attachments::new()).await;
                assert_eq!(records["records"], json!([]), "{records}");
            } else {
                verify_saved_evidence(&client, session, original_sequence, &receipt).await;
            }
            Some(receipt["throughSequence"].as_u64().unwrap())
        } else { None };
        assert!(requests.try_recv().is_err(), "the Run sent a duplicate provider request");
        if matches!(scenario, Scenario::WithinRun { image: false }) {
            verify_offline_opt_out(&client, &sandbox, connection).await;
            verify_memory_sections(&client, &sandbox.workspace, session, connection, &mut requests).await;
        }
        let history = call(&client, "agent", "history", history_tail, Attachments::new()).await;
        assert_eq!(history["kind"], "ready", "{history}");
        let compactions = history["chunks"].as_array().unwrap().iter()
            .filter(|chunk| chunk["role"] == "compaction").count();
        assert_eq!(compactions, 1, "{history}");
        if let Some(disabled) = disabled_status {
            let status = call(&client, "agent", "automaticMemory", json!({"sessionId":session}), Attachments::new()).await;
            assert_eq!(status, disabled, "automatic compaction changed memory status while disabled");
            let path = sandbox.root.join("runtime-rust.sqlite");
            let session = session.to_owned();
            let idle = tokio::task::spawn_blocking(move || {
                rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
                    .query_row("SELECT pending_through IS NULL AND settled_through=?2 FROM agent_memory_automatic_sessions WHERE session=?1",
                        rusqlite::params![session, disabled["settledThrough"].as_u64().unwrap()], |row| row.get::<_,bool>(0)).unwrap()
            }).await.unwrap();
            assert!(idle, "a disabled session accumulated new automatic work");
        }
        host.quit(&mut client).await.unwrap();
        let run = &finished["execution"]["runId"];
        if let Some(earlier_run) = earlier_run {
            assert_ne!(run, &earlier_run);
            verify_cross_run_cut(&sandbox, session, &earlier_run, run, through.unwrap()).await;
            assert_successful_attempts(&sandbox, session, &earlier_run, 3).await;
            assert_successful_attempts(&sandbox, session, run, 1).await;
        } else if !cancel_after_adoption {
            let expected = if matches!(scenario, Scenario::ToolRequested) { 5 } else { 4 };
            assert_successful_attempts(&sandbox, session, run, expected).await;
        }
    })).catch_unwind().await;
    server.shutdown().await;
    host.cleanup().await.unwrap();
    match result {
        Ok(result) => result.expect("bounded background compaction and adoption"),
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

async fn assert_successful_attempts(sandbox: &Sandbox, session: &str, run: &Value, count: usize) {
    let facts = identities(sandbox, session, run).await;
    let outcomes: Vec<_> = facts
        .iter()
        .filter(|fact| fact["kind"] == "model_closed")
        .map(|fact| &fact["outcome"])
        .collect();
    assert_eq!(outcomes, vec![&json!("success"); count]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proactive_compaction_runs_alongside_main_and_adopts_with_the_new_tool_result() {
    exercise(Scenario::WithinRun { image: false }).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proactive_compaction_adopts_a_checkpoint_covering_normalized_images() {
    exercise(Scenario::WithinRun { image: true }).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proactive_compaction_waits_for_the_threshold_across_runs() {
    exercise(Scenario::LaterRun).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proactive_compaction_adopted_by_compact_context_does_not_trigger_memory() {
    exercise(Scenario::ToolRequested).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proactive_compaction_after_run_cancellation_respects_inflight_user_deletion() {
    exercise(Scenario::CancelAfterAdoption).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proactive_compaction_keeps_readable_ranges_on_their_first_attempt() {
    exercise(Scenario::UnreadableSource).await;
}

#[tokio::test]
async fn proactive_compaction_while_global_memory_is_off_preserves_the_cursor() {
    exercise(Scenario::GlobalMemoryOff).await;
}

#[tokio::test]
async fn proactive_compaction_reports_database_failure() {
    exercise(Scenario::DatabaseFailure(DatabaseFault::AfterClaim)).await;
}

#[tokio::test]
async fn proactive_compaction_retries_database_failure_before_claim() {
    exercise(Scenario::DatabaseFailure(DatabaseFault::BeforeClaim)).await;
}
