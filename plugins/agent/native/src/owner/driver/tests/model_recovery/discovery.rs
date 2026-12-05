/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements. See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership. The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License. You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied. See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

use super::*;
use maka_agent_api::session::StoredSessionConfiguration;
use maka_agent_facts::configuration::ConnectionCatalogEntryUpdate;
struct Fixture {
    rig: Rig,
    boot: Boot,
    bot: String,
    model: Value,
}
impl Fixture {
    async fn new(server: &MockAiServer) -> Self {
        Self::with_tools(server, &[]).await
    }
    async fn with_tools(server: &MockAiServer, extra: &[Value]) -> Self {
        Self::configured(server, extra, false, false).await
    }
    async fn configured(
        server: &MockAiServer,
        extra: &[Value],
        code_mode: bool,
        tool_discovery: bool,
    ) -> Self {
        let mut rig = Rig::new().unwrap();
        let base = rig.directory.path().to_path_buf();
        let boot = bootstrap_with(&base, server.base_url(), |config| {
            config["toolDiscovery"] = json!(tool_discovery);
            config["bot"] = json!(true);
            config["scheduledTasks"] = json!(true);
            config["recall"] = json!(true);
            config["workspaceRoots"] = json!([
                {"label":"source","path":base.join("workspace")},
                {"label":"destination","path":base.join("other-workspace")}
            ]);
            config["tools"] = json!([
                {
                    "name":"Read","description":"Read a workspace file.",
                    "input":"json","result":"image","confirmation":"preapproved",
                    "target":{"kind":"import","name":"files"},"method":"read"
                },
                {
                    "name":"Write","description":"Write a workspace file.",
                    "input":"json","result":"json","confirmation":"preapproved",
                    "target":{"kind":"import","name":"files"},"method":"write"
                }
            ]);
            config["tools"]
                .as_array_mut()
                .unwrap()
                .extend_from_slice(extra);
            #[cfg(target_os = "macos")]
            config["tools"].as_array_mut().unwrap().push(json!({
                "name":"Shell","description":"Execute a workspace shell command.",
                "input":"shell","result":"json","confirmation":"preapproved",
                "target":{"kind":"import","name":"processes"},"method":"execute"
            }));
        })
        .await
        .unwrap();
        std::fs::create_dir_all(base.join("other-workspace")).unwrap();
        std::fs::write(
            base.join("workspace").join("discovery.txt"),
            "Observed fixture evidence",
        )
        .unwrap();
        attach(&mut rig, &boot).await.unwrap();
        let client = rig.client.as_ref().unwrap();
        let catalog = call(client, "settings", "connections", json!({"kind":"start"}))
            .await
            .unwrap();
        let connection=call(client,"settings","create",json!({"expectedCatalogRevision":catalog["revision"],"connection":{"slug":"discovery","name":"Discovery fixture","provider":{"packageId":"maka.providers","entryId":"maka.providers","scope":"profile","name":"ollama"},"configuration":{"baseUrl":boot.base_url},"enabled":true,"enabledModelIds":["llama3.2"],"modelOverrides":{"llama3.2":{"codeMode":code_mode,"apiProtocol":"openai-chat-completions"}}}})).await.unwrap();
        assert_eq!(connection["kind"], "committed");
        let model = json!({"kind":"model","connectionId":connection["connection"]["connectionId"],"modelId":"llama3.2","thinkingLevel":null});
        let opened = call(
            client,
            "agent",
            "openBot",
            json!({
                "workspace":{"kind":"directory","path":base.join("workspace")}
            }),
        )
        .await
        .unwrap();
        let bot = opened["sessionId"].as_str().unwrap().to_string();
        call(
            client,
            "agent",
            "selectBackend",
            json!({"sessionId":bot,"backend":model}),
        )
        .await
        .unwrap();
        Self {
            rig,
            boot,
            bot,
            model,
        }
    }
    fn owner(&self) -> Arc<Owner> {
        self.rig.captured.lock().unwrap().as_ref().unwrap().clone()
    }
    fn active_worker(&self) -> String {
        self.owner()
            .scheduler
            .investigation
            .read()
            .unwrap()
            .as_ref()
            .unwrap()
            .worker
            .clone()
    }
    async fn query(&self, method: &str, input: Value) -> Value {
        call(self.rig.client.as_ref().unwrap(), "agent", method, input)
            .await
            .unwrap_or_else(|e| panic!("{method}: {e}"))
    }
    async fn create(&self, title: &str) -> String {
        self.create_scheduled(
            title,
            &format!("Check authorized sources for {title}"),
            json!({"kind":"interval","everySeconds":3600,"startAt":maka_agent_authority::now()+3_600_000}),
        )
        .await
    }
    async fn create_scheduled(&self, title: &str, direction: &str, schedule: Value) -> String {
        self.create_with_worker_tools(title, direction, schedule, Some("session"))
            .await
    }
    async fn create_with_worker_tools(
        &self,
        title: &str,
        direction: &str,
        schedule: Value,
        tools: Option<&str>,
    ) -> String {
        let effect = self.effect(tools.unwrap_or("read_only")).await;
        self.create_effect(title, direction, schedule, effect).await
    }
    async fn create_effect(
        &self,
        title: &str,
        direction: &str,
        schedule: Value,
        effect: Value,
    ) -> String {
        let catalog = self.preview(&effect, None).await;
        let catalog = match effect["selectedTools"].as_object() {
            Some(chosen) => json!(
                catalog
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|name| {
                        let name = name.as_str().unwrap();
                        name == "DiscoveryComplete" || chosen.contains_key(name)
                    })
                    .collect::<Vec<_>>()
            ),
            None => catalog,
        };
        let result=self.query("schedule",json!({"kind":"create","input":{"task":{"title":title,"intentBody":direction,"schedule":schedule,"effect":effect,"maxFires":null,"expiresAt":null},"timezone":"UTC","misfire":"latest","approvedTools":catalog}})).await;
        assert_eq!(result["kind"], "committed", "{result}");
        result["taskId"].as_str().unwrap().to_owned()
    }
    async fn effect(&self, tools: &str) -> Value {
        let config = self.owner().session(&self.bot).await.unwrap().configuration;
        json!({"kind":"discovery","target":{"sessionId":self.bot,"workspace":config.workspace,"permissions":config.permissions,"boundaryRevision":config.boundary_revision,"binding":config.binding},"model":{"connectionId":self.model["connectionId"],"modelId":"llama3.2"},"thinkingLevel":null,"workerTools":tools})
    }
    async fn preview(&self, effect: &Value, task_id: Option<&str>) -> Value {
        let preview = self
            .query(
                "schedules",
                json!({
                    "kind":"preview_discovery","effect":effect,"taskId":task_id,
                }),
            )
            .await;
        assert_eq!(preview["kind"], "discovery_tools", "{preview}");
        preview["names"].clone()
    }
    async fn reapprove(&self, task: &str, profile: &str) -> Value {
        let detail = self.detail(task).await;
        let effect = self.effect(profile).await;
        let names = self.preview(&effect, Some(task)).await;
        self.query("schedule", json!({
            "kind":"approve","taskId":task,"revision":detail["revision"],"input":{
                "task": {"title":detail["task"]["title"],"intentBody":detail["task"]["intent"]["body"],
                    "schedule":detail["task"]["schedule"],"effect":effect,
                    "maxFires":detail["task"]["maxFires"],"expiresAt":detail["task"]["expiresAt"]},
                "timezone":detail["timezone"], "misfire":detail["misfire"], "approvedTools":names
            },
        })).await
    }
    async fn detail(&self, task: &str) -> Value {
        self.query("schedules", json!({"kind":"get","taskId":task}))
            .await["detail"]
            .clone()
    }
    async fn change(&self, task: &str, kind: &str) {
        tokio::time::timeout(Duration::from_secs(45), async {
            loop {
                let d = self.detail(task).await;
                let r = self
                    .query(
                        "schedule",
                        json!({"kind":kind,"taskId":task,"revision":d["revision"]}),
                    )
                    .await;
                match r["kind"].as_str() {
                    Some("committed") => return,
                    // Settlement can advance the plan revision between get and change.
                    Some("conflict") => tokio::task::yield_now().await,
                    _ => panic!("{kind} {task}: {r}"),
                }
            }
        })
        .await
        .expect("schedule change did not settle");
    }
    async fn settled(&self, task: &str, count: usize) -> Value {
        tokio::time::timeout(Duration::from_secs(45), async {
            loop {
                let d = self.detail(task).await;
                if d["task"]["runs"].as_array().unwrap().len() == count {
                    return d;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap()
    }
    async fn send(&self, text: &str, quotes: Value) -> Value {
        self.query("send",json!({"sessionId":self.bot,"message":text,"quotes":quotes,"backend":self.model,"delivery":"queue"})).await
    }
    async fn outbox(&self) -> Value {
        self.query("botOutbox", json!({})).await["messages"].clone()
    }
    async fn quiescent(&self, session: &str) {
        let owner = self.owner();
        loop {
            if owner
                .durable
                .session_quiescence(owner.run_owner(), session.to_owned())
                .await
                .unwrap()
                .is_quiescent()
                && !owner.runs.state().await.busy(session)
            {
                return;
            }
            tokio::task::yield_now().await;
        }
    }
    async fn close(&mut self) {
        let errors = self.rig.finish().await;
        assert!(errors.is_empty(), "{errors:?}");
    }
    async fn change_source(&mut self, update: fn(&mut StoredSessionConfiguration)) {
        self.close().await;
        self.rig.captured.lock().unwrap().take();
        self.rig.client = None;
        self.rig.host = None;
        self.rig.store = None;
        let store = root(self.rig.directory.path(), false).await.unwrap();
        let session = store
            .get_session::<StoredSessionConfiguration>(&self.bot)
            .await
            .unwrap()
            .unwrap();
        store
            .update_session_metadata(
                &self.bot,
                session.revision,
                move |config: &mut StoredSessionConfiguration| {
                    update(config);
                    Ok(())
                },
            )
            .await
            .unwrap();
        store.shutdown().await.unwrap();
        drop(store);
        self.rig.stop_serving = CancellationToken::new();
        attach(&mut self.rig, &self.boot).await.unwrap();
    }
    async fn change_model_endpoint(&self, server: &MockAiServer) {
        self.update_model_connection(ConnectionCatalogEntryUpdate {
            configuration: Some(json!({
                "baseUrl":server.base_url()
            })),
            ..Default::default()
        })
        .await;
    }
    async fn update_model_connection(&self, changes: ConnectionCatalogEntryUpdate) {
        use maka_agent_facts::configuration::{
            CatalogMutationResult, ConnectionVersionBasis, UpdateCatalogConnectionInput,
        };

        let owner = self.owner();
        let catalog = owner.configuration.catalog().await.unwrap();
        let connection_id = self.model["connectionId"].as_str().unwrap();
        let connection = catalog
            .connections
            .iter()
            .find(|connection| connection.connection_id == connection_id)
            .unwrap();
        let updated = owner
            .configuration
            .update_connection(UpdateCatalogConnectionInput {
                expected: ConnectionVersionBasis {
                    connection_id: connection_id.to_owned(),
                    revision: connection.revision,
                },
                changes,
            })
            .await
            .unwrap();
        assert!(
            matches!(updated, CatalogMutationResult::Committed { .. }),
            "{updated:?}"
        );
    }
    async fn reopen(&mut self) {
        self.close().await;
        self.rig.captured.lock().unwrap().take();
        self.rig.client = None;
        self.rig.host = None;
        self.rig.store = None;
        self.rig.stop_serving = CancellationToken::new();
        attach(&mut self.rig, &self.boot).await.unwrap();
    }
}
async fn next(server: &mut MockAiServer) -> (TurnHandle, Value) {
    let mut turn = tokio::time::timeout(Duration::from_secs(45), server.next_turn())
        .await
        .unwrap()
        .expect("model request missing");
    let body = std::mem::take(&mut turn.request.raw_body);
    (turn, body)
}
fn tool(turn: TurnHandle, name: &str, input: Value) {
    let input = if ["DiscoveryComplete", "DiscoveryMemory"].contains(&name) {
        json!({ "request": input })
    } else {
        input
    };
    turn.send_plan(
        TurnPlan::new()
            .push_tool_call(format!("call_{}", Uuid::new_v4()), name, input)
            .with_usage(Usage::new(100, 10))
            .finish(FinishReason::ToolCalls),
    );
}
/// A worker must read something before `DiscoveryComplete` is accepted.
async fn investigate(server: &mut MockAiServer, turn: TurnHandle) -> TurnHandle {
    tool(turn, "Read", json!({"path":"discovery.txt"}));
    next(server).await.0
}
async fn complete(server: &mut MockAiServer, turn: TurnHandle, input: Value) {
    let turn = investigate(server, turn).await;
    tool(turn, "DiscoveryComplete", input);
}
fn output(body: &Value) -> Value {
    let text = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["role"] == "tool")
        .unwrap()["content"]
        .as_str()
        .unwrap();
    serde_json::from_str(text).unwrap_or(json!({"error":text}))
}
async fn memory(server: &mut MockAiServer, turn: TurnHandle, input: Value) -> (TurnHandle, Value) {
    tool(turn, "DiscoveryMemory", input);
    let (s, b) = next(server).await;
    (s, output(&b))
}
async fn quiet(f: &Fixture, server: &mut MockAiServer, turn: TurnHandle) {
    turn.reply_text("Investigation received.");
    tokio::time::timeout(Duration::from_secs(45), f.quiescent(&f.bot))
        .await
        .expect("Bot Run did not settle before Host teardown");
    assert!(
        tokio::time::timeout(Duration::from_millis(100), server.next_turn())
            .await
            .is_err()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn completed_discovery_chat_matches_expanded_work_after_reopen() {
    let mut server = MockAiBuilder::new().interactive(8).start().await.unwrap();
    let mut f = Fixture::new(&server).await;
    let title = "Check the release feed";
    let task = f.create(title).await;
    f.change(&task, "trigger_now").await;
    let (turn, _) = next(&mut server).await;
    let worker = f.active_worker();
    let response = "I checked the release feed.";
    turn.send_plan(
        TurnPlan::new()
            .push_text(response)
            .push_tool_call(
                "finish-discovery",
                "DiscoveryComplete",
                json!({"request":{"kind":"no_report","note":"No changes"}}),
            )
            .with_usage(Usage::new(100, 10))
            .finish(FinishReason::ToolCalls),
    );
    let settled = f.settled(&task, 1).await;
    assert_eq!(settled["task"]["runs"][0]["outcome"], "ok");
    f.reopen().await;

    let chat = f
        .query(
            "history",
            json!({"sessionId":worker,"position":{"kind":"tail"},"view":"chat","includeThinking":true}),
        )
        .await;
    let through = &chat["through"];
    let chat_rows = chat["chunks"].as_array().unwrap();
    let final_reply = chat_rows
        .iter()
        .find(|row| row["finalOutput"] == true)
        .expect("final reply in chat");
    assert_eq!(final_reply["text"], response);
    let anchor = chat_rows
        .iter()
        .find(|row| row["foldedWork"].is_object())
        .expect("folded work anchor in chat");
    let expanded = f
        .query(
            "history",
            json!({"sessionId":worker,"position":{"kind":"row","field":"body","position":anchor["position"]},
                "view":"turn","through":through,"includeThinking":true}),
        )
        .await;
    let turn_rows = expanded["chunks"].as_array().unwrap();
    let origin = json!({"kind":"discovery","taskId":task,"title":title});
    let opening_group = turn_rows
        .iter()
        .find(|row| row["origin"] == origin)
        .expect("discovery opening group in expanded turn");
    assert_eq!(opening_group["work"]["messages"], 1);
    let steps = f
        .query(
            "history",
            json!({"sessionId":worker,"position":{"kind":"row","field":opening_group["field"],"position":opening_group["position"]},
                "view":"steps","through":through,"includeThinking":true}),
        )
        .await;
    let conversation = f
        .query(
            "history",
            json!({"sessionId":worker,"position":{"kind":"tail"},"view":"conversation","through":through,"includeThinking":true}),
        )
        .await;
    f.close().await;

    for page in [&expanded, &steps, &conversation] {
        assert_eq!(&page["through"], through);
    }
    let full_opening = conversation["chunks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["origin"] == origin)
        .expect("unfolded discovery opening in conversation");
    let [opening] = steps["chunks"].as_array().unwrap().as_slice() else {
        panic!("expected one discovery message step: {steps}");
    };
    assert_eq!(opening["origin"], origin);
    assert_eq!(opening["position"], full_opening["position"]);
    assert_eq!(opening["text"], full_opening["text"]);
    let prompt = opening["text"].as_str().unwrap();
    assert!(prompt.contains("Perform one authorized investigation"));
    assert!(prompt.contains(title));
    assert_eq!(opening["totalBytes"], json!(prompt.len()));

    for (kind, expected) in [("messages", 1), ("tools", 1)] {
        let expanded_count: u64 = turn_rows
            .iter()
            .filter_map(|row| row["work"][kind].as_u64())
            .sum();
        assert_eq!(expanded_count, expected, "expanded {kind}");
        assert_eq!(
            final_reply["foldedWork"][kind], expanded_count,
            "folded {kind}"
        );
    }
    assert!(
        chat_rows.iter().all(|row| row["origin"] != origin),
        "discovery opening should only appear when its folded work is expanded: {chat}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_notification_receipt_is_idempotent_across_retry_and_reopen() {
    let mut server = MockAiBuilder::new().interactive(8).start().await.unwrap();
    let mut f = Fixture::new(&server).await;
    let task = f.create("Notification receipt").await;
    f.change(&task, "trigger_now").await;
    let (turn, request) = next(&mut server).await;
    let worker = f.active_worker();
    let tools = request["tools"].as_array().unwrap();
    assert!(tools.iter().any(|tool| tool["function"]["name"] == "Read"));
    #[cfg(target_os = "macos")]
    assert!(tools.iter().any(|tool| tool["function"]["name"] == "Shell"));
    // Azure-hosted and OpenAI function tools reject schemas that are not plain objects.
    for tool in tools {
        let schema = &tool["function"]["parameters"];
        assert!(
            schema["type"] == "object"
                && schema.get("oneOf").is_none()
                && schema.get("anyOf").is_none(),
            "{tool}"
        );
    }
    let observation =
        json!({"text":"Evidence remains useful after notification.","references":["source.md"]});
    tool(
        turn,
        "DiscoveryComplete",
        json!({"kind":"no_report","note":"placeholder"}),
    );
    let (turn, body) = next(&mut server).await;
    assert!(
        output(&body)
            .to_string()
            .contains("no investigation tool has returned anything"),
        "{body}"
    );
    complete(
        &mut server,
        turn,
        json!({"kind":"report","text":"A useful finding","notes":[observation]}),
    )
    .await;
    let (turn, _) = next(&mut server).await;
    let (turn, page) = memory(&mut server, turn, json!({"action":"list"})).await;
    let record = page["records"][0]["id"].clone();
    let (turn, entry) = memory(&mut server, turn, json!({"action":"get","record":record})).await;
    assert_eq!(entry["content"]["result"]["notes"], json!([observation]));
    let input = json!({"messageId":"notification-uncertain","messages":[{"text":"A useful finding"}],"discovery":{"record":record,"reason":"verified"}});
    tool(turn, "SendUser", input.clone());
    let (turn, _) = next(&mut server).await;
    quiet(&f, &mut server, turn).await;
    let original = f.outbox().await;
    assert_eq!(original.as_array().unwrap().len(), 1);
    let publication = &original[0];
    let run = f.settled(&task, 1).await["task"]["runs"][0].clone();
    assert_eq!(publication["discovery"]["recordId"], record);
    assert_eq!(
        publication["discovery"]["workerSessionId"],
        run["sessionId"]
    );
    assert_eq!(
        publication["discovery"]["workerTurnId"],
        entry["source"]["turnId"]
    );
    f.change_source(|config| config.boundary_revision += 1)
        .await;
    f.change(&task, "trigger_now").await;
    let blocked = f.settled(&task, 2).await;
    assert_eq!(blocked["task"]["status"], "paused", "{blocked}");
    assert_eq!(blocked["approved"], false, "{blocked}");
    assert!(blocked["task"]["nextFireAt"].is_null(), "{blocked}");
    assert_eq!(
        blocked["task"]["lastError"],
        "scheduler_authorization_changed"
    );
    assert_eq!(f.reapprove(&task, "session").await["kind"], "committed");
    assert_eq!(f.detail(&task).await["task"]["status"], "active");
    assert_eq!(f.outbox().await, original);
    f.send("Retry the original notification", json!([])).await;
    let (turn, _) = next(&mut server).await;
    tool(turn, "SendUser", input);
    let (turn, body) = next(&mut server).await;
    assert!(body.to_string().contains("Already sent"), "{body}");
    let (turn, page) = memory(&mut server, turn, json!({"action":"list","related":record})).await;
    assert_eq!(page["records"].as_array().unwrap().len(), 2, "{page}");
    assert_eq!(page["records"][0]["kind"], "notified");
    assert_eq!(f.outbox().await, original);
    let (turn, sent_source) = memory(
        &mut server,
        turn,
        json!({"action":"get","record":page["records"][0]["id"]}),
    )
    .await;
    assert_eq!(
        sent_source["source_path"],
        format!("maka://session/{}", f.bot)
    );
    assert_eq!(
        sent_source["content"]["message_id"],
        "notification-uncertain"
    );
    quiet(&f, &mut server, turn).await;
    let quote = json!({"text":"Do not repeat this finding", "label":"Proactive discovery",
        "sourceMessageId":format!("bot/{}",publication["sequence"]),"sourceTurnId":publication["turnId"],
        "source":{"sessionId":f.bot,"sessionName":"Bot","capturedAt":maka_agent_authority::now(),"truncated":false}});
    let sent = f.send("", json!([quote])).await;
    let (turn, body) = next(&mut server).await;
    assert!(body.to_string().contains("Do not repeat this finding"));
    let (turn, rejected) = memory(
        &mut server,
        turn,
        json!({"action":"feedback","record":"another-investigation","note":"Wrong target"}),
    )
    .await;
    assert!(
        rejected
            .to_string()
            .contains("feedback_does_not_match_quoted_discovery"),
        "{rejected}"
    );
    let (turn, saved) = memory(
        &mut server,
        turn,
        json!({"action":"feedback","note":"Stop repeating this"}),
    )
    .await;
    assert_eq!(saved["recorded"], true, "{saved}");
    let (turn, source) = memory(
        &mut server,
        turn,
        json!({"action":"get","record":saved["record"]}),
    )
    .await;
    assert_eq!(source["source_path"], format!("maka://session/{}", f.bot));
    assert_eq!(source["content"]["message_id"], sent["messageId"]);
    quiet(&f, &mut server, turn).await;
    f.reopen().await;
    let mut position = json!({"kind":"tail"});
    let mut through = Value::Null;
    let displayed = loop {
        let history = f
            .query(
                "history",
                json!({"sessionId":f.bot,"position":position,"through":through}),
            )
            .await;
        through = history["through"].clone();
        if let Some(chunk) = history["chunks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|chunk| chunk["messageId"] == sent["messageId"] && chunk["offset"] == 0)
        {
            break chunk.clone();
        }
        assert!(
            !history["before"].is_null(),
            "quoted message missing from history: {sent}"
        );
        let before = json!({"kind":"before","cursor":history["before"]});
        assert_ne!(before, position, "history cursor did not advance");
        position = before;
    };
    assert_eq!(
        displayed["quotes"],
        json!([{ "text":quote["text"], "label":quote["label"], "truncated":false }])
    );
    assert_eq!(displayed["hasReferences"], true);
    assert_eq!(displayed["text"], "");
    let history = f
        .query(
            "history",
            json!({"sessionId":worker,"position":{"kind":"tail"}}),
        )
        .await;
    let opening = history["chunks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|chunk| {
            chunk["offset"] == 0
                && chunk["text"].as_str().is_some_and(|text| {
                    text.contains("Check authorized sources for Notification receipt")
                })
        })
        .expect("persisted discovery prompt missing from worker history");
    assert_eq!(
        opening["origin"],
        json!({
            "kind":"discovery", "taskId":task, "title":"Notification receipt"
        })
    );
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_late_notification_keeps_the_original_outbox_and_quoted_feedback_together() {
    let mut server = MockAiBuilder::new().interactive(8).start().await.unwrap();
    let mut f = Fixture::new(&server).await;
    let task = f.create("Late notification").await;
    let mut records = vec![];
    for subject in ["First finding", "Second finding"] {
        f.change(&task, "trigger_now").await;
        let (worker, _) = next(&mut server).await;
        complete(&mut server, worker, json!({"kind":"report","text":subject})).await;
        let (bot, _) = next(&mut server).await;
        let (bot, page) = memory(&mut server, bot, json!({"action":"list"})).await;
        records.push(page["records"][0]["id"].as_str().unwrap().to_owned());
        quiet(&f, &mut server, bot).await;
        f.settled(&task, records.len()).await;
    }
    assert_ne!(records[0], records[1]);
    f.send("Publish the first finding.", json!([])).await;
    let (bot, _) = next(&mut server).await;
    tool(
        bot,
        "SendUser",
        json!({"messageId":"two-parts","messages":[{"text":"Finding"},{"text":"Details"}]}),
    );
    let (bot, _) = next(&mut server).await;
    let notified = |record: &str| json!({"action":"notified","record":record,"reason":"verified","message_id":"two-parts"});
    let (bot, linked) = memory(&mut server, bot, notified(&records[0])).await;
    assert_eq!(linked["recorded"], true, "{linked}");
    let (bot, rejected) = memory(&mut server, bot, notified(&records[1])).await;
    assert!(
        rejected
            .to_string()
            .contains("notification_linked_to_another_discovery"),
        "{rejected}"
    );
    let (bot, other) = memory(
        &mut server,
        bot,
        json!({"action":"list","related":records[1]}),
    )
    .await;
    assert!(
        other["records"]
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry["kind"] != "notified")
    );
    quiet(&f, &mut server, bot).await;
    f.reopen().await;
    let outbox = f.query("botOutbox", json!({})).await;
    assert_eq!(outbox["through"], 2);
    assert_eq!(outbox["discoveryLink"]["revision"], 1);
    let messages = outbox["messages"].as_array().unwrap();
    assert!(
        messages
            .iter()
            .all(|message| message["discovery"]["recordId"] == records[0])
    );
    let second = &messages[1];
    let quote = json!({"text":"Details","sourceMessageId":format!("bot/{}", second["sequence"]),
        "sourceTurnId":second["turnId"],"source":{"sessionId":f.bot,"sessionName":"Bot",
        "capturedAt":maka_agent_authority::now(),"truncated":false}});
    f.send("Please stop.", json!([quote])).await;
    let (bot, _) = next(&mut server).await;
    let (bot, retried) = memory(&mut server, bot, notified(&records[0])).await;
    assert_eq!(retried, linked);
    let (bot, feedback) = memory(
        &mut server,
        bot,
        json!({"action":"feedback","note":"Stop this finding"}),
    )
    .await;
    let (bot, entry) = memory(
        &mut server,
        bot,
        json!({"action":"get","record":feedback["record"]}),
    )
    .await;
    assert_eq!(entry["content"]["record"], records[0], "{entry}");
    quiet(&f, &mut server, bot).await;
    f.close().await;
}

fn assert_requires_reapproval(detail: &Value, message: &str) {
    assert_eq!(detail["task"]["status"], "paused", "{detail}");
    assert_eq!(detail["approved"], false, "{detail}");
    assert!(detail["task"]["nextFireAt"].is_null(), "{detail}");
    assert_eq!(
        detail["task"]["lastError"], "scheduler_authorization_changed",
        "{detail}"
    );
    assert_eq!(detail["task"]["runs"][0]["outcome"], "blocked", "{detail}");
    assert_eq!(detail["task"]["runs"][0]["message"], message, "{detail}");
}

async fn check_removed_credential(at_delivery: bool) {
    use maka_agent_facts::{
        configuration::{
            ConnectionCredentialKind, ConnectionCredentialTarget, CredentialLocator,
            CredentialMutationResult, CredentialVaultQueryResult, DeleteCredentialInput,
        },
        oauth::{LoginStart, Target},
        provider::{AuthenticationInput, Credential},
    };
    use maka_config::oauth::enrollment::{LoginCompletion, LoginPreparation};

    let mut server = MockAiBuilder::new().interactive(8).start().await.unwrap();
    let mut f = Fixture::new(&server).await;
    let healthy = f.create("Healthy plan with a separate connection").await;
    let owner = f.owner();
    let store = &owner.configuration;
    let client = f.rig.client.as_ref().unwrap();
    let catalog = call(client, "settings", "connections", json!({"kind":"start"}))
        .await
        .unwrap();
    let created = call(client, "settings", "create", json!({
        "expectedCatalogRevision": catalog["revision"],
        "connection": {"slug":"keyed-discovery", "name":"Synthetic keyed connection",
            "provider":{"packageId":"maka.providers","entryId":"maka.providers","scope":"profile","name":"new-api"},
            "configuration":{"baseUrl":f.boot.base_url}, "enabled":true,"enabledModelIds":["llama3.2"],
            "modelOverrides":{"llama3.2":{"codeMode":false,"apiProtocol":"openai-chat-completions"}}}
    })).await.unwrap();
    assert_eq!(created["kind"], "committed", "{created}");
    let id = created["connection"]["connectionId"]
        .as_str()
        .unwrap()
        .to_owned();
    let target =
        |row: maka_agent_facts::configuration::ConnectionCatalogEntry| ConnectionCredentialTarget {
            connection_id: row.connection_id,
            revision: row.revision,
            slug: row.slug,
            provider: row.provider,
            configuration: row.configuration,
        };
    let row = store
        .catalog()
        .await
        .unwrap()
        .connections
        .into_iter()
        .find(|row| row.connection_id == id)
        .unwrap();
    let original = target(row);
    let login = LoginStart {
        attempt_id: "discovery-test-login".into(),
        expected_credential: None,
        target: Target::Existing {
            expected: original.clone(),
            configuration: original.configuration,
        },
        authentication: AuthenticationInput {
            method: "api-key".into(),
            input: json!({"apiKey":"synthetic-fixture-token"}),
        },
    };
    let LoginPreparation::Ready(ticket) = store.prepare_oauth_login(login).await.unwrap() else {
        panic!("Cannot enroll fixture connection")
    };
    assert!(ticket.claim().await.unwrap());
    assert!(matches!(
        ticket
            .complete(
                Credential {
                    secret: "synthetic-fixture-token".into(),
                    refresh_at: None
                },
                1
            )
            .await
            .unwrap(),
        LoginCompletion::Committed(_)
    ));

    let mut effect = f.effect("session").await;
    effect["model"]["connectionId"] = json!(id);
    let task = f.create_effect("Plan whose authorization will become unavailable","Check a synthetic fixture",
        json!({"kind":"interval","everySeconds":3600,"startAt":maka_agent_authority::now()+3_600_000}), effect).await;
    let worker = if at_delivery {
        f.change(&task, "trigger_now").await;
        let (turn, _) = next(&mut server).await;
        Some(investigate(&mut server, turn).await)
    } else {
        None
    };
    let row = store
        .catalog()
        .await
        .unwrap()
        .connections
        .into_iter()
        .find(|row| row.connection_id == id)
        .unwrap();
    let locator = CredentialLocator::Connection {
        connection_id: id.clone(),
        kind: ConnectionCredentialKind::Provider,
    };
    let CredentialVaultQueryResult::Status { status } =
        store.credential_status(locator).await.unwrap()
    else {
        panic!("Key missing from test setup")
    };
    assert!(matches!(
        store
            .delete_credential(DeleteCredentialInput {
                expected: status.basis().unwrap(),
                expected_connection: Some(target(row))
            })
            .await
            .unwrap(),
        CredentialMutationResult::Committed { .. }
    ));
    if let Some(turn) = worker {
        tool(
            turn,
            "DiscoveryComplete",
            json!({"kind":"report","text":"Synthetic finding"}),
        );
    } else {
        f.change(&task, "trigger_now").await;
    }
    let blocked = f.settled(&task, 1).await;
    assert_requires_reapproval(&blocked, "agent_authentication_required");
    assert_eq!(blocked["task"]["runs"][0]["runId"].is_string(), at_delivery);
    assert!(blocked["pendingFire"].is_null());
    assert_eq!(f.outbox().await, json!([]));
    f.change(&healthy, "trigger_now").await;
    let (control, _) = next(&mut server).await;
    complete(
        &mut server,
        control,
        json!({"kind":"no_report","note":"Control ran"}),
    )
    .await;
    assert_eq!(
        f.settled(&healthy, 1).await["task"]["runs"][0]["outcome"],
        "ok"
    );
    assert_eq!(f.reapprove(&task, "session").await["kind"], "committed");
    let renewed = f.detail(&task).await;
    assert_eq!(
        renewed["task"]["effect"]["model"]["connectionId"],
        f.model["connectionId"]
    );
    assert_eq!(renewed["task"]["status"], "active");
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_releases_the_slot_when_required_credentials_are_removed() {
    check_removed_credential(false).await;
    check_removed_credential(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_releases_the_slot_when_its_workspace_disappears() {
    let mut server = MockAiBuilder::new().interactive(8).start().await.unwrap();
    let mut f = Fixture::new(&server).await;
    let workspace = f.rig.directory.path().join("workspace");
    let moved = f.rig.directory.path().join("moved-workspace");
    for reporting in [false, true] {
        let task = f.create("Check the approved workspace").await;
        if reporting {
            f.change(&task, "trigger_now").await;
            let (worker, _) = next(&mut server).await;
            let worker = investigate(&mut server, worker).await;
            std::fs::rename(&workspace, &moved).unwrap();
            tool(
                worker,
                "DiscoveryComplete",
                json!({"kind":"report","text":"Workspace finding"}),
            );
        } else {
            std::fs::rename(&workspace, &moved).unwrap();
            f.change(&task, "trigger_now").await;
        }
        let blocked = f.settled(&task, 1).await;
        assert_requires_reapproval(&blocked, "agent_workspace_unavailable");
        assert_eq!(blocked["task"]["runs"][0]["runId"].is_string(), reporting);
        assert!(blocked["pendingFire"].is_null());
        assert_eq!(f.outbox().await, json!([]));
        std::fs::rename(&moved, &workspace).unwrap();
    }
    let healthy = f.create("Independent plan").await;
    f.change(&healthy, "trigger_now").await;
    let (control, _) = next(&mut server).await;
    complete(
        &mut server,
        control,
        json!({"kind":"no_report","note":"Control ran"}),
    )
    .await;
    assert_eq!(
        f.settled(&healthy, 1).await["task"]["runs"][0]["outcome"],
        "ok"
    );
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_rejects_script_edits_even_when_the_existing_grant_matches() {
    let server = MockAiBuilder::new().interactive(8).start().await.unwrap();
    let mut f = Fixture::new(&server).await;
    let task = f.create("Time-based investigation").await;
    let detail = f.detail(&task).await;
    let effect = detail["task"]["effect"].clone();
    let names = f.preview(&effect, Some(&task)).await;
    let result = f.query("schedule", json!({
        "kind":"update", "taskId":task, "revision":detail["revision"],
        "input":{"task":{"title":"Script check","intentBody":"Check only on a match","schedule":{
            "kind":"script","source":"console.log(false)","everySeconds":60,"startAt":maka_agent_authority::now()+1000
        },"effect":effect,"maxFires":null,"expiresAt":null},"timezone":"UTC","misfire":"latest","approvedTools":names}
    })).await;
    assert_eq!(
        result["reason"], "discovery_requires_time_schedule",
        "{result}"
    );
    let unchanged = f.detail(&task).await;
    assert_eq!(unchanged["revision"], detail["revision"]);
    assert_eq!(unchanged["task"]["schedule"], detail["task"]["schedule"]);
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_invalidates_changed_model_routes_and_releases_the_slot() {
    let mut original = MockAiBuilder::new().interactive(8).start().await.unwrap();
    let mut updated = MockAiBuilder::new().interactive(8).start().await.unwrap();
    let mut f = Fixture::new(&original).await;
    f.change_source(|config| config.tools = Some(vec!["Read".into()]))
        .await;
    let stale = f.create("Approved before the endpoint changed").await;
    f.change_source(|config| config.tools = None).await;
    f.change_model_endpoint(&updated).await;
    f.change(&stale, "trigger_now").await;

    let blocked = f.settled(&stale, 1).await;
    assert_requires_reapproval(&blocked, "background_model_route_changed");
    assert!(blocked["task"]["runs"][0]["runId"].is_null(), "{blocked}");
    assert_eq!(
        blocked["task"]["effect"]["selectedTools"],
        json!({"Read":"read_files"})
    );
    let available = f.preview(&f.effect("session").await, Some(&stale)).await;
    assert!(available.as_array().unwrap().contains(&json!("Write")));

    let reporting = f.create("Route changes while investigating").await;
    f.change(&reporting, "trigger_now").await;
    let (turn, _) = next(&mut updated).await;
    let turn = investigate(&mut updated, turn).await;
    f.change_model_endpoint(&original).await;
    tool(
        turn,
        "DiscoveryComplete",
        json!({"kind":"report","text":"A finding on the previously approved route"}),
    );
    let blocked = f.settled(&reporting, 1).await;
    assert_requires_reapproval(&blocked, "background_model_route_changed");
    assert!(blocked["task"]["runs"][0]["runId"].is_string(), "{blocked}");
    assert_eq!(f.outbox().await, json!([]));

    assert_eq!(f.reapprove(&stale, "session").await["kind"], "committed");
    f.change(&stale, "trigger_now").await;
    let (turn, _) = next(&mut original).await;
    complete(
        &mut original,
        turn,
        json!({"kind":"no_report","note":"Checked after reapproval"}),
    )
    .await;
    assert_eq!(
        f.settled(&stale, 2).await["task"]["runs"][0]["outcome"],
        "ok"
    );
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_invalidates_unavailable_models_before_worker_and_report_admission() {
    let mut server = MockAiBuilder::new().interactive(8).start().await.unwrap();
    let mut f = Fixture::new(&server).await;
    let waiting = f.create("Approved before disabling the connection").await;
    let reporting = f.create("Model removed before report delivery").await;

    f.update_model_connection(ConnectionCatalogEntryUpdate {
        enabled: Some(false),
        ..Default::default()
    })
    .await;
    f.change(&waiting, "trigger_now").await;
    let blocked = f.settled(&waiting, 1).await;
    assert_requires_reapproval(&blocked, "background_model_unavailable");
    assert!(blocked["task"]["runs"][0]["runId"].is_null(), "{blocked}");

    f.update_model_connection(ConnectionCatalogEntryUpdate {
        enabled: Some(true),
        ..Default::default()
    })
    .await;
    f.change(&reporting, "trigger_now").await;
    let (turn, _) = next(&mut server).await;
    let turn = investigate(&mut server, turn).await;
    f.update_model_connection(ConnectionCatalogEntryUpdate {
        enabled_model_ids: Some(vec![]),
        ..Default::default()
    })
    .await;
    tool(
        turn,
        "DiscoveryComplete",
        json!({"kind":"report","text":"A finding whose delivery model was removed"}),
    );
    let blocked = f.settled(&reporting, 1).await;
    assert_requires_reapproval(&blocked, "background_model_unavailable");
    assert!(blocked["task"]["runs"][0]["runId"].is_string(), "{blocked}");
    assert_eq!(f.outbox().await, json!([]));

    f.update_model_connection(ConnectionCatalogEntryUpdate {
        enabled_model_ids: Some(vec!["llama3.2".into()]),
        ..Default::default()
    })
    .await;
    assert_eq!(f.reapprove(&waiting, "session").await["kind"], "committed");
    f.change(&waiting, "trigger_now").await;
    let (turn, _) = next(&mut server).await;
    complete(
        &mut server,
        turn,
        json!({"kind":"no_report","note":"Checked after enabling the model again"}),
    )
    .await;
    assert_eq!(
        f.settled(&waiting, 2).await["task"]["runs"][0]["outcome"],
        "ok"
    );
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_pause_resume_cancels_only_the_original_fire_before_next_worker() {
    let mut server = MockAiBuilder::new().interactive(8).start().await.unwrap();
    let mut f = Fixture::new(&server).await;
    let first = f.create("A").await;
    let second = f.create("B").await;
    f.change(&first, "trigger_now").await;
    let (turn, _) = next(&mut server).await;
    let (_socket, result) = memory(
        &mut server,
        turn,
        json!({"action":"checkpoint","note":{"text":"cancelled checkpoint"}}),
    )
    .await;
    assert_eq!(result["staged"], true);
    f.change(&second, "trigger_now").await;
    assert!(
        tokio::time::timeout(Duration::from_millis(100), server.next_turn())
            .await
            .is_err()
    );
    f.change(&first, "pause").await;
    f.change(&first, "resume").await;
    let done = f.settled(&first, 1).await;
    assert_eq!(done["task"]["runs"][0]["outcome"], "blocked");
    let (turn, body) = next(&mut server).await;
    assert!(!body.to_string().contains("cancelled checkpoint"));
    let (turn, page) = memory(&mut server, turn, json!({"action":"list"})).await;
    assert_eq!(page["records"], json!([]));
    complete(
        &mut server,
        turn,
        json!({"kind":"no_report","note":"B completed"}),
    )
    .await;
    f.settled(&second, 1).await;
    assert_eq!(f.outbox().await, json!([]));
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_resume_does_not_upgrade_an_existing_read_only_plan() {
    let mut server = MockAiBuilder::new().interactive(8).start().await.unwrap();
    let mut f = Fixture::new(&server).await;
    let task = f.create_with_worker_tools(
        "Original read-only approval", "Check one file",
        json!({"kind":"interval","everySeconds":3600,"startAt":maka_agent_authority::now()+3_600_000}),
        None,
    ).await;
    f.change(&task, "pause").await;
    f.change(&task, "resume").await;
    assert_eq!(
        f.detail(&task).await["task"]["effect"]["workerTools"],
        "read_only"
    );
    f.change(&task, "trigger_now").await;
    let (worker, request) = next(&mut server).await;
    let tools = request["tools"].as_array().unwrap();
    assert!(
        tools
            .iter()
            .any(|t| t["function"]["name"] == "DiscoveryComplete")
    );
    assert!(!tools.iter().any(|t| matches!(
        t["function"]["name"].as_str(),
        Some("Shell" | "Write" | "tool_search" | "ScheduledTask")
    )));
    for name in ["Read", "RecallMaterial"] {
        assert!(
            tools.iter().any(|tool| tool["function"]["name"] == name),
            "{tools:?}"
        );
    }
    tool(worker, "Read", json!({"path":"discovery.txt"}));
    let (worker, body) = next(&mut server).await;
    assert!(
        output(&body)
            .to_string()
            .contains("Observed fixture evidence"),
        "{body}"
    );
    tool(
        worker,
        "DiscoveryComplete",
        json!({"kind":"no_report","note":"Read-only check"}),
    );
    let done = f.settled(&task, 1).await;
    let worker = done["task"]["runs"][0]["sessionId"].as_str().unwrap();
    assert_eq!(
        f.owner()
            .session(worker)
            .await
            .unwrap()
            .configuration
            .permissions,
        crate::owner::discovery::permissions()
    );
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_previews_and_enforces_the_bot_tool_ceiling() {
    let mut server = MockAiBuilder::new().interactive(8).start().await.unwrap();
    let mut f = Fixture::new(&server).await;
    f.change_source(|config| config.tools = Some(vec!["ScheduledTask".into()]))
        .await;

    let names = f.preview(&f.effect("session").await, None).await;
    assert_eq!(names, json!(["DiscoveryComplete", "ScheduledTask"]));
    let task = f.create("Investigation under the explicit ceiling").await;
    f.change(&task, "trigger_now").await;
    let (worker, request) = next(&mut server).await;
    assert_eq!(json!(model_tool_names(&request)), names);
    assert!(
        !request["messages"]
            .to_string()
            .contains("Use DiscoveryMemory to read")
    );
    tool(
        worker,
        "ScheduledTask",
        json!({"request":{"mode":"list","after":null}}),
    );
    let (worker, _) = next(&mut server).await;
    tool(
        worker,
        "DiscoveryComplete",
        json!({"kind":"no_report","note":"Finished with approved tools"}),
    );
    assert_eq!(
        f.settled(&task, 1).await["task"]["runs"][0]["outcome"],
        "ok"
    );
    f.send("Check the Bot tool ceiling", json!([])).await;
    let (turn, request) = next(&mut server).await;
    let tools = request["tools"].as_array().unwrap();
    assert!(
        tools
            .iter()
            .any(|tool| tool["function"]["name"] == "ScheduledTask"),
        "{tools:?}"
    );
    assert!(
        !tools
            .iter()
            .any(|tool| tool["function"]["name"] == "DiscoveryMemory"),
        "{tools:?}"
    );
    quiet(&f, &mut server, turn).await;
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_approves_grouped_aliases_and_rechecks_the_parent_ceiling() {
    let mut server = MockAiBuilder::new().interactive(8).start().await.unwrap();
    let mut f = Fixture::with_tools(&server, &[
        json!({"name":"OpenDocument","description":"Read a document.","input":"json","result":"image","confirmation":"preapproved","target":{"kind":"import","name":"files"},"method":"read"}),
        json!({"name":"BrowseConversations","description":"List conversations.","input":"json","result":"json","confirmation":"preapproved","target":{"kind":"export","name":"agent"},"method":"sessionList"}),
        json!({"name":"SessionRead","description":"List available models.","input":"json","result":"json","confirmation":"preapproved","target":{"kind":"export","name":"agent"},"method":"models"}),
        json!({"name":"InspectSetup","description":"Read plugin settings.","result":"json","confirmation":"preapproved","target":{"kind":"import","name":"management"},"method":"readSettings"}),
        json!({"name":"ChangeSetup","description":"Configure a plugin.","result":"json","confirmation":"preapproved","target":{"kind":"import","name":"management"},"method":"configure"}),
    ]).await;
    let read_only = f.preview(&f.effect("read_only").await, None).await;
    let eligible = read_only.as_array().unwrap();
    assert!(
        eligible.contains(&json!("BrowseConversations"))
            && !eligible.contains(&json!("SessionRead")),
        "{eligible:?}"
    );
    let mut effect = f.effect("session").await;
    let preview = f
        .query(
            "schedules",
            json!({"kind":"preview_discovery","effect":effect}),
        )
        .await;
    assert_eq!(preview["groups"]["OpenDocument"], "read_files");
    assert_eq!(preview["groups"]["InspectSetup"], "other");
    assert_eq!(preview["groups"]["ChangeSetup"], "plugin_management");
    assert_eq!(preview["groups"]["DiscoveryMemory"], "history");
    assert!(preview["groups"].get("DiscoveryComplete").is_none());
    let schedule = json!({"kind":"interval","everySeconds":3600,"startAt":maka_agent_authority::now()+3_600_000});
    effect["selectedTools"] = json!({"ChangeSetup":"other"});
    let rejected = f.query("schedule",json!({"kind":"create","input":{
        "task":{"title":"Stale category","intentBody":"","schedule":schedule,"effect":effect},
        "timezone":"UTC","misfire":"latest","approvedTools":["ChangeSetup","DiscoveryComplete"]
    }})).await;
    assert_eq!(
        rejected["reason"], "scheduler_discovery_tools_changed",
        "{rejected}"
    );

    effect["selectedTools"] = json!({"OpenDocument":"read_files","InspectSetup":"other"});
    let task = f
        .create_effect("Grouped tools", "", schedule, effect.clone())
        .await;
    f.reopen().await;
    let preview = f
        .query(
            "schedules",
            json!({"kind":"preview_discovery","effect":effect,"taskId":task}),
        )
        .await;
    assert_eq!(
        preview["approvedNames"],
        json!(["DiscoveryComplete", "InspectSetup", "OpenDocument"])
    );
    f.change(&task, "trigger_now").await;
    let (worker, request) = next(&mut server).await;
    assert_eq!(
        model_tool_names(&request),
        ["DiscoveryComplete", "InspectSetup", "OpenDocument"]
    );
    let opening = request["messages"].to_string();
    assert!(
        !opening.contains("recent_conversations")
            && !opening.contains("use SessionList to find conversations")
    );
    tool(worker, "OpenDocument", json!({"path":"discovery.txt"}));
    let (worker, response) = next(&mut server).await;
    assert!(
        output(&response)
            .to_string()
            .contains("Observed fixture evidence"),
        "{response}"
    );
    tool(
        worker,
        "DiscoveryComplete",
        json!({"kind":"no_report","note":"Checked"}),
    );
    f.settled(&task, 1).await;
    f.change_source(|config| config.tools = Some(vec!["Read".into()]))
        .await;
    f.change(&task, "trigger_now").await;
    let (worker, request) = next(&mut server).await;
    assert_eq!(model_tool_names(&request), ["DiscoveryComplete"]);
    tool(
        worker,
        "DiscoveryComplete",
        json!({"kind":"no_report","note":"Finished"}),
    );
    f.settled(&task, 2).await;
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_preview_omits_tools_attached_only_to_the_bot_session() {
    use maka_agent_facts::configuration::mcp::{ServerConfiguration, Transport};
    let server = MockAiBuilder::new().interactive(8).start().await.unwrap();
    let mut f = Fixture::new(&server).await;
    let owner = f.owner();
    let directory = f.rig.directory.path();
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../mcp/tests/server.mjs");
    let config = ServerConfiguration::new(
        "session-demo".into(),
        Transport::Stdio {
            command: "node".into(),
            args: vec![
                script.to_str().unwrap().into(),
                "normal".into(),
                directory.join("mcp-events.jsonl").to_str().unwrap().into(),
            ],
            cwd: directory.to_str().unwrap().into(),
            env: Default::default(),
            pass_env: vec![],
        },
    );
    let servers = Arc::new(
        crate::mcp::Servers::open(&[config], &owner.configuration)
            .await
            .unwrap(),
    );
    let generation = crate::mcp::ClientGeneration::fresh();
    let projects = &owner.mcp_projects;
    projects.begin_client(&f.bot, generation).unwrap();
    projects
        .publish_client(&f.bot, generation, servers.clone())
        .unwrap();
    let client_tool = "mcp__session_demo__echo";
    assert!(
        projects
            .with_client(&f.bot, projects.base.clone())
            .unwrap()
            .tools
            .contains(client_tool)
    );
    let names = f.preview(&f.effect("session").await, None).await;
    let names = names.as_array().unwrap();
    assert!(
        names.contains(&json!("Read")) && !names.contains(&json!(client_tool)),
        "{names:?}"
    );
    projects.withdraw_client(&f.bot, generation);
    servers.close().await.unwrap();
    projects.remove_client(&f.bot, generation);
    f.close().await;
}

fn model_tool_names(request: &Value) -> Vec<&str> {
    let mut names: Vec<_> = request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    names
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_standard_tools_pin_the_displayed_list_until_reapproved() {
    let mut server = MockAiBuilder::new().interactive(8).start().await.unwrap();
    let mut f = Fixture::new(&server).await;
    f.change_source(|config| config.tools = Some(vec!["ScheduledTask".into()]))
        .await;
    let effect = f.effect("session").await;
    let names = f.preview(&effect, None).await;
    assert!(
        !names.as_array().unwrap().iter().any(|name| name == "Read"),
        "{names}"
    );
    f.change_source(|config| config.tools = Some(vec!["Read".into()]))
        .await;
    let effect = f.effect("session").await;
    assert_eq!(
        f.preview(&effect, None).await,
        json!(["DiscoveryComplete", "Read"])
    );
    let task = f.create("Approved tool ceiling").await;

    // Ordinary Session gains Write again. The existing plan keeps its approved Read.
    f.change_source(|config| config.tools = None).await;
    f.change(&task, "pause").await;
    f.change(&task, "resume").await;
    f.change(&task, "trigger_now").await;
    let (turn, request) = next(&mut server).await;
    let names = |request: &Value| {
        request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["function"]["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let original = names(&request);
    assert!(original.iter().any(|name| name == "Read"), "{original:?}");
    assert!(!original.iter().any(|name| name == "Write"), "{original:?}");
    complete(
        &mut server,
        turn,
        json!({"kind":"no_report","note":"Restricted search"}),
    )
    .await;
    assert_eq!(
        f.settled(&task, 1).await["task"]["runs"][0]["outcome"],
        "ok"
    );

    assert_eq!(f.reapprove(&task, "session").await["kind"], "committed");
    f.change(&task, "trigger_now").await;
    let (turn, request) = next(&mut server).await;
    let expanded = names(&request);
    assert!(expanded.iter().any(|name| name == "Write"), "{expanded:?}");
    assert!(
        !expanded.iter().any(|name| name == "SendUser"),
        "{expanded:?}"
    );
    #[cfg(target_os = "macos")]
    let turn = {
        assert!(expanded.iter().any(|name| name == "Shell"), "{expanded:?}");
        tool(
            turn,
            "Shell",
            json!({"command":"printf approved-shell","login":false}),
        );
        let (turn, body) = next(&mut server).await;
        let shell_result = output(&body).to_string();
        assert!(shell_result.contains("approved-shell"), "{shell_result}");
        turn
    };
    complete(
        &mut server,
        turn,
        json!({"kind":"no_report","note":"Updated scope"}),
    )
    .await;
    assert_eq!(
        f.settled(&task, 2).await["task"]["runs"][0]["outcome"],
        "ok"
    );
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_memory_tool_searches_record_text_and_relationships() {
    let mut server = MockAiBuilder::new().interactive(8).start().await.unwrap();
    let mut f = Fixture::new(&server).await;
    let task = f.create("Older useful record").await;
    f.change(&task, "trigger_now").await;
    let (turn, _) = next(&mut server).await;
    complete(
        &mut server,
        turn,
        json!({"kind":"report","text":"Migration original-search-marker"}),
    )
    .await;
    let (turn, _) = next(&mut server).await;
    let (turn, page) = memory(&mut server, turn, json!({"action":"list"})).await;
    let record = page["records"][0]["id"].clone();
    let (turn, saved) = memory(
        &mut server, turn,
        json!({"action":"correct","record":record,"note":{"text":"He said \"stop\"\nCheck the next line"}})
    ).await;
    assert_eq!(saved["recorded"], true);
    let (turn, page) = memory(
        &mut server,
        turn,
        json!({"action":"list","query":"He said \"stop\"\nCheck","related":record}),
    )
    .await;
    assert_eq!(page["records"].as_array().unwrap().len(), 1);
    assert_eq!(page["records"][0]["sequence"], 2);
    assert_eq!(page["records"][0]["related"], record);
    assert_eq!(page["next_before"], Value::Null);
    let (turn, page) = memory(&mut server, turn, json!({"action":"list","query":"kind"})).await;
    assert_eq!(page["records"], json!([]));
    quiet(&f, &mut server, turn).await;
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduler_dry_run_rejects_oversize_state_without_saving_a_task() {
    let mut server = MockAiBuilder::new().interactive(4).start().await.unwrap();
    let mut f = Fixture::new(&server).await;
    f.send("Preview this automation", json!([])).await;
    let (turn, _) = next(&mut server).await;
    tool(
        turn,
        "ScheduledTask",
        json!({"request":{"mode":"test_script",
        "source":"console.log(true)", "state":"x".repeat(65_535)}}),
    );
    let (turn, body) = next(&mut server).await;
    let preview = output(&body);
    assert_eq!(preview["ok"], false, "{preview}");
    assert_eq!(preview["error"], "state exceeds 65536 JSON bytes");
    assert!(preview["durationMs"].is_u64());
    assert_eq!(
        f.query("schedules", json!({"kind":"list"})).await["tasks"],
        json!([])
    );
    quiet(&f, &mut server, turn).await;
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_model_proposals_require_bot_identity_and_human_approval() {
    let mut server = MockAiBuilder::new().interactive(8).start().await.unwrap();
    let mut f = Fixture::new(&server).await;
    let proposal = json!({"request":{"mode":"create","title":"Proposed discovery","intentBody":"Check authorized documents","effect":"discovery","schedule":{"kind":"interval","everySeconds":3600,"startAt":maka_agent_authority::now()+3_600_000},"timezone":"UTC"}});
    let created=f.query("create",json!({"title":"Ordinary proposer","automaticTitle":false,"labels":[],"tools":["ScheduledTask","DiscoveryComplete","DiscoveryMemory"],"workspace":{"kind":"directory","path":f.rig.directory.path().join("workspace")}})).await;
    let session = created["session"]["id"].as_str().unwrap();
    f.query("send",json!({"sessionId":session,"message":"Propose a discovery","backend":f.model,"delivery":"queue"})).await;
    let (turn, body) = next(&mut server).await;
    assert!(
        body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|tool| !matches!(
                tool["function"]["name"].as_str(),
                Some("DiscoveryComplete" | "DiscoveryMemory")
            ))
    );
    tool(turn, "ScheduledTask", proposal.clone());
    let (turn, body) = next(&mut server).await;
    assert!(
        output(&body).to_string().contains("discovery_requires_bot"),
        "{body}"
    );
    turn.reply_text("Cannot propose discovery here");
    f.quiescent(session).await;
    assert_eq!(
        f.query("schedules", json!({"kind":"discovery","sessionId":f.bot}))
            .await["tasks"],
        json!([])
    );
    f.send("Propose a discovery", json!([])).await;
    let (turn, _) = next(&mut server).await;
    tool(turn, "ScheduledTask", proposal);
    let (turn, _) = next(&mut server).await;
    let page = f
        .query("schedules", json!({"kind":"discovery","sessionId":f.bot}))
        .await;
    let task = &page["tasks"][0];
    let id = task["id"].as_str().unwrap();
    assert_eq!(task["status"], "paused");
    assert_eq!(task["approved"], false);
    assert_eq!(
        f.detail(id).await["task"]["effect"]["workerTools"],
        "read_only"
    );
    assert!(task["backgroundFollowup"].is_null());
    tool(
        turn,
        "ScheduledTask",
        json!({"request":{"mode":"resume","taskId":id,"revision":task["revision"]}}),
    );
    let (turn, body) = next(&mut server).await;
    assert!(
        output(&body)
            .to_string()
            .contains("scheduler_user_approval_required"),
        "{body}"
    );
    quiet(&f, &mut server, turn).await;
    f.change(id, "approve").await;

    f.send("Pause and then resume your discovery", json!([]))
        .await;
    let (mut turn, _) = next(&mut server).await;
    for (mode, status) in [("pause", "paused"), ("resume", "active")] {
        let revision = f.detail(id).await["revision"].clone();
        tool(
            turn,
            "ScheduledTask",
            json!({"request":{"mode":mode,"taskId":id,"revision":revision}}),
        );
        let (reply, body) = next(&mut server).await;
        assert_eq!(output(&body)["taskId"], id, "{body}");
        assert_eq!(f.detail(id).await["task"]["status"], status);
        turn = reply;
    }
    quiet(&f, &mut server, turn).await;

    f.change(id, "pause").await;
    f.reopen().await;
    f.send("Try to pause and resume the paused plan", json!([]))
        .await;
    let (turn, _) = next(&mut server).await;
    tool(
        turn,
        "ScheduledTask",
        json!({"request":{"mode":"pause","taskId":id,"revision":f.detail(id).await["revision"]}}),
    );
    let (turn, body) = next(&mut server).await;
    assert_eq!(output(&body)["taskId"], id, "{body}");
    tool(
        turn,
        "ScheduledTask",
        json!({"request":{"mode":"resume","taskId":id,"revision":f.detail(id).await["revision"]}}),
    );
    let (turn, body) = next(&mut server).await;
    assert!(
        output(&body)
            .to_string()
            .contains("scheduler_user_resume_required"),
        "{body}"
    );
    assert_eq!(f.detail(id).await["task"]["status"], "paused");
    quiet(&f, &mut server, turn).await;

    f.change(id, "resume").await;
    f.change(id, "trigger_now").await;
    let (worker, _) = next(&mut server).await;
    complete(
        &mut server,
        worker,
        json!({"kind":"no_report","note":"Checked after user approval"}),
    )
    .await;
    assert_eq!(f.settled(id, 1).await["task"]["runs"][0]["outcome"], "ok");
    f.close().await;
}

async fn report_to_bot(f: &Fixture, server: &mut MockAiServer, task: &str) -> (TurnHandle, Value) {
    f.change(task, "trigger_now").await;
    let (worker, request) = next(server).await;
    complete(
        server,
        worker,
        json!({"kind":"report","text":"Check the release date again after the update."}),
    )
    .await;
    let (bot, _) = next(server).await;
    (bot, request)
}

async fn propose_followup(
    server: &mut MockAiServer,
    bot: TurnHandle,
    title: &str,
    schedule: Value,
    worker_tools: Option<&str>,
) -> (TurnHandle, Value) {
    let mut request = json!({"mode":"create","title":title,"intentBody":"Check the updated release date","effect":"discovery","schedule":schedule,"timezone":"UTC"});
    if let Some(worker_tools) = worker_tools {
        request["workerTools"] = json!(worker_tools);
    }
    tool(bot, "ScheduledTask", json!({ "request": request }));
    let (turn, request) = next(server).await;
    (turn, output(&request))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_report_authorizes_one_time_followup_but_not_a_recurring_or_chained_plan() {
    let mut server = MockAiBuilder::new().interactive(8).start().await.unwrap();
    let mut f = Fixture::new(&server).await;
    let mut effect = f.effect("read_only").await;
    effect["selectedTools"] = json!({"Read":"read_files"});
    let parent = f.create_effect(
        "Approved release watch", "Check the release date",
        json!({"kind":"interval","everySeconds":3600,"startAt":maka_agent_authority::now()+3_600_000}), effect,
    ).await;
    let (bot, parent_request) = report_to_bot(&f, &mut server, &parent).await;
    assert_eq!(
        model_tool_names(&parent_request),
        ["DiscoveryComplete", "Read"]
    );
    let at = maka_agent_authority::now() + 3_600_000;
    let once = json!({"kind":"once","runAt":at});
    let (bot, recurring) = propose_followup(
        &mut server,
        bot,
        "New recurring watch",
        json!({"kind":"interval","everySeconds":3600,"startAt":at}),
        None,
    )
    .await;
    assert_eq!(recurring["approved"], false, "{recurring}");
    let (bot, wider) = propose_followup(
        &mut server,
        bot,
        "Follow-up requesting Session tools",
        once.clone(),
        Some("session"),
    )
    .await;
    assert_eq!(wider["approved"], false, "{wider}");
    let waiting = f.detail(wider["taskId"].as_str().unwrap()).await;
    assert_eq!(waiting["task"]["status"], "paused");
    assert_eq!(waiting["task"]["effect"]["workerTools"], "session");

    let (bot, result) =
        propose_followup(&mut server, bot, "One-time follow-up", once.clone(), None).await;
    assert_eq!(result["approved"], true, "{result}");
    let followup = result["taskId"].as_str().unwrap();
    let detail = f.detail(followup).await;
    assert_eq!(detail["task"]["status"], "active");
    assert_eq!(
        detail["task"]["effect"],
        f.detail(&parent).await["task"]["effect"]
    );
    let page = f
        .query("schedules", json!({"kind":"discovery","sessionId":f.bot}))
        .await;
    let background = page["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|task| task["backgroundFollowup"] == true)
        .map(|task| &task["id"])
        .collect::<Vec<_>>();
    assert_eq!(background, vec![&result["taskId"]]);
    quiet(&f, &mut server, bot).await;

    let (bot, followup_request) = report_to_bot(&f, &mut server, followup).await;
    assert_eq!(
        model_tool_names(&followup_request),
        ["DiscoveryComplete", "Read"]
    );
    let (bot, chained) = propose_followup(&mut server, bot, "Chained follow-up", once, None).await;
    assert_eq!(chained["approved"], false, "{chained}");
    quiet(&f, &mut server, bot).await;
    assert_eq!(
        f.settled(followup, 1).await["task"]["runs"][0]["outcome"],
        "ok"
    );
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_schedules_the_next_check_from_the_finished_investigation() {
    let mut server = MockAiBuilder::new().interactive(8).start().await.unwrap();
    let mut f = Fixture::new(&server).await;
    let delay = 1_800_000;
    let task = f
        .create_scheduled(
            "Check after the previous run",
            "Look for a changed release date.",
            json!({
                "kind": "interval",
                "everySeconds": 1800,
                "startAt": maka_agent_authority::now() + delay,
                "cadence": "after_completion"
            }),
        )
        .await;
    f.change(&task, "trigger_now").await;
    let (worker, _) = next(&mut server).await;
    complete(
        &mut server,
        worker,
        json!({"kind":"no_report","note":"Finished the manual check"}),
    )
    .await;
    let done = f.settled(&task, 1).await;
    let next_at = done["task"]["runs"][0]["at"].as_u64().unwrap() + delay;
    assert_eq!(done["task"]["nextFireAt"], json!(next_at));

    f.reopen().await;
    assert_eq!(f.detail(&task).await["task"]["nextFireAt"], json!(next_at));
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_restart_settles_an_interrupted_original_run_without_replay() {
    let mut server = MockAiBuilder::new().interactive(8).start().await.unwrap();
    let mut f = Fixture::new(&server).await;
    let task = f.create("Interrupted investigation").await;
    f.change(&task, "trigger_now").await;
    let (_socket, _) = next(&mut server).await;
    let worker = f.active_worker();
    f.reopen().await;
    let original = f
        .owner()
        .durable
        .latest_run(worker.clone())
        .await
        .unwrap()
        .unwrap();
    // Restart resumes the interrupted original run after its frozen-retry delay;
    // wait for that recovered attempt before stopping so settlement cannot race it.
    let (_resumed, _) = next(&mut server).await;
    assert_eq!(
        f.owner()
            .durable
            .runs(worker.clone(), None, 10)
            .await
            .unwrap(),
        vec![original]
    );
    f.query("stop", json!({"sessionId":worker,"runId":original}))
        .await;
    let done = f.settled(&task, 1).await;
    assert_eq!(done["task"]["runs"][0]["outcome"], "failed");
    assert_eq!(done["task"]["runs"][0]["sessionId"], worker);
    assert_eq!(done["task"]["runs"][0]["runId"], json!(original));
    assert_eq!(
        f.owner()
            .durable
            .runs(worker.clone(), None, 10)
            .await
            .unwrap(),
        vec![original]
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(100), server.next_turn())
            .await
            .is_err()
    );
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_startup_commits_stop_for_a_paused_worker_before_queue_recovery() {
    let mut server = MockAiBuilder::new().interactive(8).start().await.unwrap();
    let mut f = Fixture::new(&server).await;
    let task = f.create("Paused while the Host was stopping").await;
    f.change(&task, "trigger_now").await;
    let (_socket, _) = next(&mut server).await;
    let worker = f.active_worker();
    let owner = f.owner();
    let run = owner.durable.latest_run(worker).await.unwrap().unwrap();

    // Hold the scheduler at the persisted pause, before its next reconciliation.
    let producer = owner.producer_gate.lock().await;
    f.change(&task, "pause").await;
    let paused = owner.durable.frontier(run).await.unwrap();
    assert!(!paused.stopped && paused.terminal.is_none());

    owner.restore_discovery().await.unwrap();
    assert!(owner.durable.frontier(run).await.unwrap().stopped);
    drop(producer);

    let done = f.settled(&task, 1).await;
    assert_eq!(done["task"]["status"], "paused");
    assert_eq!(done["task"]["runs"][0]["outcome"], "blocked");
    assert_eq!(done["task"]["runs"][0]["runId"], json!(run));
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_desktop_lists_only_its_plans_and_tracks_the_original_worker() {
    let mut server = MockAiBuilder::new().interactive(8).start().await.unwrap();
    let mut f = Fixture::new(&server).await;
    let task = f.create("Desktop plan").await;
    let schedule = f.detail(&task).await["task"]["schedule"].clone();
    let target = f.detail(&task).await["task"]["effect"]["target"].clone();
    let automation = f.query("schedule", json!({"kind":"create","input":{"task":{
        "title":"Unrelated automation","intentBody":"Other task","schedule":schedule,"effect":{"kind":"session","target":target,"model":f.model},"maxFires":null,"expiresAt":null},"timezone":"UTC","misfire":"latest"}})).await;
    assert_eq!(automation["kind"], "committed");
    let automation_page = f.query("schedules", json!({"kind":"list"})).await;
    assert_eq!(automation_page["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(automation_page["tasks"][0]["title"], "Unrelated automation");
    let page = f
        .query("schedules", json!({"kind":"discovery","sessionId":f.bot}))
        .await;
    assert_eq!(page["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(page["tasks"][0]["id"], task);
    let other = f
        .query(
            "create",
            json!({"title":"Other session","automaticTitle":false,"labels":[],
        "workspace":{"kind":"directory","path":f.rig.directory.path().join("workspace")}}),
        )
        .await;
    assert_eq!(
        f.query(
            "schedules",
            json!({"kind":"discovery","sessionId":other["session"]["id"]})
        )
        .await["tasks"],
        json!([])
    );
    f.change(&task, "trigger_now").await;
    let (turn, _) = next(&mut server).await;
    let owner = f.owner();
    let mut updates = owner.schedule_changes();
    let active = tokio::time::timeout(Duration::from_secs(45), async {
        loop {
            let active = f.detail(&task).await["investigation"].clone();
            if !active.is_null() {
                break active;
            }
            updates.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    assert_eq!(active["phase"], "investigating");
    assert_ne!(active["sessionId"], f.bot);
    assert!(!active["turnId"].as_str().unwrap().is_empty());
    complete(
        &mut server,
        turn,
        json!({"kind":"no_report","note":"No material change"}),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(45), updates.changed())
        .await
        .unwrap()
        .unwrap();
    let done = f.settled(&task, 1).await;
    assert!(done["investigation"].is_null());
    assert_eq!(done["task"]["runs"][0]["sessionId"], active["sessionId"]);
    assert_eq!(
        f.query(
            "schedules",
            json!({"kind":"discovery","sessionId":f.bot,"expectedRevision":page["revision"]})
        )
        .await["kind"],
        "changed"
    );
    drop(owner);
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn schedules_read_grant_cannot_run_test_schedule_script_and_mutation_enforces_sandbox_floor()
{
    let server = MockAiBuilder::new().interactive(2).start().await.unwrap();
    let mut f = Fixture::new(&server).await;
    let client = f.rig.client.as_ref().unwrap();

    // A consumer granted only agent.schedules can read schedules & session counts...
    let listed = call(
        client,
        "schedules_readonly",
        "schedules",
        json!({"kind": "list"}),
    )
    .await
    .unwrap();
    assert_eq!(listed["kind"], "page");
    let count = call(
        client,
        "schedules_readonly",
        "schedules",
        json!({"kind": "session_count", "sessionId": f.bot}),
    )
    .await
    .unwrap();
    assert_eq!(count["kind"], "session_count");
    assert_eq!(count["active"], 0);

    // ...but MUST NOT be able to invoke testScheduleScript.
    let denied = call(
        client,
        "schedules_readonly",
        "testScheduleScript",
        json!({
            "sessionId": f.bot,
            "source": "console.log(true);",
        }),
    )
    .await
    .unwrap_err();
    assert!(
        denied
            .to_string()
            .contains("Application method is not granted"),
        "unexpected error: {denied}"
    );

    // Authorized caller with testScheduleScript grant reaches execution (returns structured result, never denied by auth).
    let ran = call(
        client,
        "agent",
        "testScheduleScript",
        json!({
            "sessionId": f.bot,
            "source": "console.log(true);",
        }),
    )
    .await
    .unwrap();
    assert!(ran.get("ok").and_then(Value::as_bool).is_some(), "{ran}");

    // Caller sandbox_floor is intersected with target/saved sandbox ceiling, and agent identity is rejected.
    let owner = f.owner();
    let workspace_path = f.rig.directory.path().join("workspace");
    let issuer = maka_capabilities::call::Issuer::default();
    let agent_scope = issuer
        .issue(
            maka_capabilities::call::Identity::Agent {
                execution: maka_agent_facts::durable::ExecutionIdentity {
                    session_id: f.bot.clone(),
                    turn_id: "turn".into(),
                    run_id: maka_agent_facts::durable::RunId::new(),
                },
                operation_id: None,
            },
            tokio_util::sync::CancellationToken::new(),
        )
        .unwrap();
    let agent_err = owner
        .test_schedule_script(
            maka_agent_api::contract::ScheduleScriptTest {
                session_id: f.bot.clone(),
                source: "console.log(true);".into(),
                task_id: None,
            },
            &agent_scope,
        )
        .await
        .unwrap_err();
    assert_eq!(agent_err, "scheduler_use_tool");

    // Verify caller sandbox_floor narrowing takes effect when capturing the script sandbox.
    let mut restricted_scope = issuer
        .issue(
            maka_capabilities::call::Identity::Native,
            tokio_util::sync::CancellationToken::new(),
        )
        .unwrap();
    let canonical_ws = std::fs::canonicalize(&workspace_path).unwrap();
    let denied_file = canonical_ws.join("discovery.txt");
    restricted_scope
        .restrict_sandbox(&maka_sandbox::Sandbox::Managed {
            filesystem: maka_sandbox::filesystem::Policy {
                default: maka_sandbox::filesystem::Access::Write,
                rules: vec![maka_sandbox::filesystem::Rule::exact(
                    denied_file.clone(),
                    maka_sandbox::filesystem::Access::Deny,
                )],
                deny_globs: vec![],
            },
            network: maka_sandbox::Network::Denied,
        })
        .unwrap();
    let bot_session = owner.session(&f.bot).await.unwrap();
    let captured = owner
        .capture_sandbox(&bot_session.configuration, restricted_scope.sandbox_floor())
        .await
        .unwrap();
    match captured {
        maka_sandbox::Sandbox::Managed { filesystem, .. } => {
            let compiled = filesystem.compile().unwrap();
            assert_eq!(
                compiled.access(&denied_file),
                maka_sandbox::filesystem::Access::Deny
            );
        }
        other => panic!("expected managed sandbox after floor intersection, got {other:?}"),
    }

    // Archived target session is rejected.
    let created = call(
        client,
        "agent",
        "create",
        json!({
            "workspace": {"kind": "directory", "path": workspace_path},
            "title": "To archive",
            "labels": []
        }),
    )
    .await
    .unwrap();
    let sid = created["session"]["id"].as_str().unwrap().to_string();
    let rev = created["session"]["revision"].as_u64().unwrap();
    call(
        client,
        "agent",
        "changeSession",
        json!({
            "sessionId": sid,
            "expectedRevision": rev,
            "action": "archive"
        }),
    )
    .await
    .unwrap();
    let archived_err = call(
        client,
        "agent",
        "testScheduleScript",
        json!({
            "sessionId": sid,
            "source": "console.log(true);",
        }),
    )
    .await
    .unwrap_err();
    assert!(
        archived_err
            .to_string()
            .contains("scheduler_authorization_changed"),
        "unexpected archived error: {archived_err}"
    );

    drop(owner);
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_code_mode_completion_needs_a_tool_result_inside_exec() {
    let mut server = MockAiBuilder::new().interactive(16).start().await.unwrap();
    let mut f = Fixture::configured(&server, &[], true, false).await;
    let task = f.create("Code mode evidence").await;
    f.change(&task, "trigger_now").await;
    let (worker, request) = next(&mut server).await;
    assert!(model_tool_names(&request).contains(&"exec"), "{request}");
    let refused = |body: &Value| output(body).to_string().contains("inside exec");
    tool(
        worker,
        "DiscoveryComplete",
        json!({"kind":"no_report","note":"placeholder"}),
    );
    let (worker, body) = next(&mut server).await;
    assert!(refused(&body), "{body}");
    tool(
        worker,
        "exec",
        json!({"code":"throw new Error('no tool called')","yield_time_ms":30000}),
    );
    let (worker, _) = next(&mut server).await;
    tool(
        worker,
        "DiscoveryComplete",
        json!({"kind":"no_report","note":"placeholder"}),
    );
    let (worker, body) = next(&mut server).await;
    assert!(refused(&body), "{body}");
    tool(
        worker,
        "exec",
        json!({"code":"text(JSON.stringify(await tools.DiscoveryMemory({request:{action:'list'}})))","yield_time_ms":30000}),
    );
    let (worker, body) = next(&mut server).await;
    assert!(output(&body).to_string().contains("records"), "{body}");
    tool(
        worker,
        "DiscoveryComplete",
        json!({"kind":"no_report","note":"Checked"}),
    );
    f.settled(&task, 1).await;

    // A worker with no investigation tool may finish at once.
    let mut effect = f.effect("session").await;
    effect["selectedTools"] = json!({});
    let schedule = json!({"kind":"interval","everySeconds":3600,"startAt":maka_agent_authority::now()+3_600_000});
    let empty = f.create_effect("No tools", "", schedule, effect).await;
    f.change(&empty, "trigger_now").await;
    let (worker, _) = next(&mut server).await;
    tool(
        worker,
        "DiscoveryComplete",
        json!({"kind":"no_report","note":"Nothing to inspect"}),
    );
    f.settled(&empty, 1).await;
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_completion_with_deferred_tools_needs_more_than_tool_search() {
    let mut server = MockAiBuilder::new().interactive(16).start().await.unwrap();
    let mut f = Fixture::configured(&server, &[
        json!({"name":"OpenDocument","description":"Read a document.","input":"json","result":"image","confirmation":"preapproved","target":{"kind":"import","name":"files"},"method":"read"}),
    ], false, true).await;
    let mut effect = f.effect("session").await;
    effect["selectedTools"] = json!({"OpenDocument":"read_files"});
    let schedule = json!({"kind":"interval","everySeconds":3600,"startAt":maka_agent_authority::now()+3_600_000});
    let task = f
        .create_effect("Deferred tools", "", schedule, effect)
        .await;
    f.change(&task, "trigger_now").await;
    let (worker, request) = next(&mut server).await;
    assert!(
        !model_tool_names(&request).contains(&"OpenDocument"),
        "{request}"
    );
    let refused = |body: &Value| {
        output(body)
            .to_string()
            .contains("no investigation tool has returned anything")
    };
    tool(
        worker,
        "DiscoveryComplete",
        json!({"kind":"no_report","note":"placeholder"}),
    );
    let (worker, body) = next(&mut server).await;
    assert!(refused(&body), "{body}");
    tool(
        worker,
        "tool_search",
        json!({"query":"OpenDocument","limit":1}),
    );
    let (worker, _) = next(&mut server).await;
    tool(
        worker,
        "DiscoveryComplete",
        json!({"kind":"no_report","note":"placeholder"}),
    );
    let (worker, body) = next(&mut server).await;
    assert!(refused(&body), "{body}");
    tool(worker, "OpenDocument", json!({"path":"discovery.txt"}));
    let (worker, body) = next(&mut server).await;
    assert!(
        output(&body)
            .to_string()
            .contains("Observed fixture evidence"),
        "{body}"
    );
    tool(
        worker,
        "DiscoveryComplete",
        json!({"kind":"no_report","note":"Checked"}),
    );
    f.settled(&task, 1).await;
    f.close().await;
}
