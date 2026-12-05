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
use maka_event_log::{
    StoreError,
    writeback::{Notification, Prepared, Statement},
};
use maka_plugin_core::contract::ServiceTarget;

/// Raw SQL that reports how many rows it changed, so a test cannot silently miss.
struct Sql(String);
impl Statement for Sql {
    type Value = usize;
    type Output = usize;
    fn execute(&self, c: &rusqlite::Connection) -> Result<Prepared<usize>, StoreError> {
        let changed = c.execute(&self.0, [])?;
        Ok(Prepared {
            value: changed,
            changed: changed > 0,
            notification: Notification::NONE,
        })
    }
    fn committed(changed: usize) -> usize {
        changed
    }
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}

fn message_text(request: &Value) -> String {
    request["messages"]
        .as_array()
        .map(|messages| {
            messages
                .iter()
                .filter_map(|message| message["content"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// The newest wake carried by the request, not the earlier ones kept in history.
fn wake_text(request: &Value) -> String {
    request["messages"]
        .as_array()
        .and_then(|messages| {
            messages
                .iter()
                .rev()
                .filter_map(|message| message["content"].as_str())
                .find(|content| content.contains("finished its latest run"))
        })
        .unwrap_or_default()
        .to_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bot_controls_remain_visible_with_tool_discovery() -> TestResult<()> {
    let mut rig = Rig::new()?;
    let base = rig.directory.path().to_path_buf();
    let mut provider = MockAiBuilder::new().interactive(1).start().await?;
    let boot = bootstrap_with(&base, provider.base_url(), |config| {
        config["bot"] = json!(true);
        config["scheduledTasks"] = json!(true);
        config["toolDiscovery"] = json!(true);
    })
    .await?;
    let mut observed = provider.take_interactive_rx().unwrap();
    let result: Result<TestResult<()>, _> = tokio::time::timeout(Duration::from_secs(60), async {
        attach(&mut rig, &boot).await?;
        let client = rig.client.as_ref().unwrap();
        let catalog = call(client, "settings", "connections", json!({"kind":"start"})).await?;
        let connection = call(client, "settings", "create", json!({
            "expectedCatalogRevision":catalog["revision"],
            "connection":{"slug":"bot-controls","name":"Bot controls fixture",
                "provider":{"packageId":"maka.providers","entryId":"maka.providers","scope":"profile","name":"ollama"},
                "configuration":{"baseUrl":boot.base_url},"enabled":true,"enabledModelIds":["llama3.2"],
                "modelOverrides":{"llama3.2":{"codeMode":false,"apiProtocol":"openai-chat-completions"}}}
        })).await?;
        assert_eq!(connection["kind"], "committed", "{connection}");
        let backend = json!({"kind":"model","connectionId":connection["connection"]["connectionId"],"modelId":"llama3.2"});
        let bot = call(client, "agent", "openBot", json!({})).await?;
        let bot_id = bot["sessionId"].as_str().ok_or("Bot Session missing")?;
        let mut heads = client.call("agent", "watchBotOutbox".into(), json!({"limit":0}), Attachments::new()).await?;
        heads.start().await?;
        assert!(matches!(heads.receive().await?, Reply::Subscribed));
        let Reply::Item { value: initial } = heads.pull().await? else { return Err("missing Bot head".into()); };
        assert_eq!(initial["sessionId"], bot_id);
        assert_eq!(initial["through"], 0);
        let sent = call(client, "agent", "send", json!({
            "sessionId":bot_id,"message":"Reply with hello.","backend":backend
        })).await?;
        assert_eq!(sent["kind"], "queued", "{sent}");
        let respond = observed.recv().await.ok_or("Bot request missing")?;
        let request = respond.body();
        assert!(has_tool(request, "tool_search"));
        if !has_tool(request, "SendUser") || !has_tool(request, "sleep") {
            return Err(format!("first Bot request lacks its controls: {}", request["tools"]).into());
        }
        respond.send_plan(tool_response("SendUser", json!({
            "messageId":"greeting","messages":[{"text":"Hello."}]
        })));

        let respond = observed.recv().await.ok_or("Bot follow-up missing")?;
        let request = respond.body();
        assert!(has_tool(request, "sleep"));
        respond.send_plan(tool_response("sleep", json!({})));
        quiescent_message(client, bot_id, &sent["messageId"]).await?;
        assert!(observed.try_recv().is_err(), "sleep should finish without another model request");

        let outbox = call(client, "agent", "botOutbox", json!({"sessionId":bot_id})).await?;
        assert_eq!(outbox["through"], 1, "{outbox}");
        assert_eq!(outbox["messages"][0]["text"], "Hello.", "{outbox}");

        let Reply::Item { value: unread } = heads.pull().await? else { return Err("missing SendUser update".into()); };
        assert_eq!(unread["through"], 1);
        assert_eq!(unread["readThrough"], 0);
        assert_eq!(unread["preview"], "Hello.");
        call(client, "agent", "markBotRead", json!({"sessionId":bot_id,"through":1})).await?;
        let Reply::Item { value: read } = heads.pull().await? else { return Err("missing Bot acknowledgement".into()); };
        assert_eq!(read["readThrough"], read["through"]);
        heads.cancel().await?;
        heads.close().await?;

        let ordinary = call(client, "agent", "create", json!({
            "title":"Ordinary session","automaticTitle":false,"labels":[],
            "workspace":{"kind":"directory","path":base.join("workspace")}
        })).await?;
        let session = ordinary["session"]["id"].as_str().ok_or("ordinary Session missing")?;
        let mut catalog = client.call("agent", "catalog".into(), json!({"filter":"all","position":{"kind":"start"}}), Attachments::new()).await?;
        catalog.start().await?;
        assert!(matches!(catalog.receive().await?, Reply::Subscribed));
        let sent = call(client, "agent", "send", json!({
            "sessionId":session,"message":"Reply with hello.","backend":backend
        })).await?;
        let respond = observed.recv().await.ok_or("ordinary request missing")?;
        let request = respond.body();
        assert!(!has_tool(request, "SendUser") && !has_tool(request, "sleep"));
        respond.reply_text("Hello.");
        quiescent_message(client, session, &sent["messageId"]).await?;
        let tail = loop {
            let Reply::Item { value: page } = catalog.pull().await? else { return Err("catalog closed before ordinary reply".into()); };
            if let Some(row) = page["sessions"].as_array().unwrap().iter().find(|row|
                row["id"] == session && row["activity"] == "idle" && row["hasUnread"] == true
            ) { break row["tailMessageId"].clone(); }
        };
        let history = call(client, "agent", "history", json!({"sessionId":session,"position":{"kind":"tail"},"view":"chat","includeThinking":false})).await?;
        assert!(history["chunks"].as_array().unwrap().iter().any(|chunk|
            chunk["messageId"] == tail && chunk["role"] == "assistant" && chunk["finalOutput"] == true && chunk["text"] == "Hello."
        ), "{history}");
        let read = call(client, "agent", "markRead", json!({"sessionId":session,"messageId":tail})).await?;
        assert_eq!(read["session"]["hasUnread"], false);
        catalog.cancel().await?;
        catalog.close().await?;
        Ok(())
    }).await;
    provider.shutdown().await;
    let errors = tokio::time::timeout(Duration::from_secs(30), rig.finish()).await?;
    result??;
    assert!(errors.is_empty(), "cleanup: {errors:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bot_delegation_preserves_role_models_and_ordinary_inheritance() -> TestResult<()> {
    let mut rig = Rig::new()?;
    let base = rig.directory.path().to_path_buf();
    let home = base.join("home");
    std::fs::create_dir_all(&home)?;
    let mut provider = MockAiBuilder::new().interactive(1).start().await?;
    let boot = bootstrap_with(&base, provider.base_url(), |config| {
        config["assistant"] = json!({"home": home});
        config["bot"] = json!(true);
        config["todo"] = json!(true);
        config["scheduledTasks"] = json!(true);
        config["toolDiscovery"] = json!(true);
    })
    .await?;
    let mut observed = provider.take_interactive_rx().unwrap();
    let result: Result<TestResult<()>, _> = tokio::time::timeout(Duration::from_secs(120), async {
        attach(&mut rig, &boot).await?;
        let client = rig.client.as_ref().unwrap();
        let catalog = call(client, "settings", "connections", json!({"kind":"start"})).await?;
        let connection = call(client, "settings", "create", json!({
            "expectedCatalogRevision":catalog["revision"],
            "connection":{"slug":"bot-controls","name":"Bot controls fixture",
                "provider":{"packageId":"maka.providers","entryId":"maka.providers","scope":"profile","name":"ollama"},
                "configuration":{"baseUrl":boot.base_url},"enabled":true,"enabledModelIds":["llama3.2","preset","switched","override"],
                "modelOverrides": (["llama3.2","preset","switched","override"].into_iter().map(|id|
                    (id.to_owned(), json!({"codeMode":id == "preset","apiProtocol":"openai-chat-completions","thinkingLevels":["high"]})))
                    .collect::<serde_json::Map<String,Value>>())}
        })).await?;
        assert_eq!(connection["kind"], "committed", "{connection}");
        let backend = json!({"kind":"model","connectionId":connection["connection"]["connectionId"],"modelId":"llama3.2"});
        let bot = call(client, "agent", "openBot", json!({})).await?;
        let bot_id = bot["sessionId"].as_str().ok_or("Bot Session missing")?;
        let sent = call(client, "agent", "send", json!({
            "sessionId":bot_id,"message":"Reply with hello.","backend":backend
        })).await?;
        assert_eq!(sent["kind"], "queued", "{sent}");
        let respond = observed.recv().await.ok_or("Bot request missing")?;
        let request = respond.body();
        assert!(has_tool(request, "tool_search"));
        if !has_tool(request, "SendUser") || !has_tool(request, "sleep") {
            return Err(format!("first Bot request lacks its controls: {}", request["tools"]).into());
        }
        let owner = rig.captured.lock().unwrap().clone().ok_or("Native owner missing")?;
        let role = "# Reviewer\nPreserve this role during Bot delegation.\n";
        let preset = call(client, "agent", "saveRole", json!({
            "slug":"bot-reviewer","location":"user:maka",
            "name":"Bot reviewer","description":"Review delegated work","instruction":role,
            "backend":{"kind":"model","connection":connection["connection"]["connectionId"],"modelId":"preset","thinkingLevel":"high"}
        })).await?;
        assert_eq!(preset["kind"], "saved", "{preset}");
        let mut input = json!({"role":"bot-reviewer","title":"Preset worker",
            "labels":[],"workspace":{"kind":"directory","path":base.join("workspace")}});
        let created = agent_call(&owner, bot_id, "create", input.clone()).await?;
        assert_eq!(created["kind"], "created", "{created}");
        let preset_session = created["session"]["id"].clone();
        input.as_object_mut().unwrap().remove("role");
        input["backend"] = json!({"kind":"model","connectionId":connection["connection"]["connectionId"],"modelId":"preset"});
        let ordinary = agent_call(&owner, bot_id, "create", input).await?;
        assert_eq!(ordinary["kind"], "created", "{ordinary}");
        for (round, expected) in ["preset", "switched", "override", "switched", "llama3.2"].into_iter().enumerate() {
            let session = if round == 4 { &ordinary["session"]["id"] } else { &preset_session };
            let selected = |model| json!({"kind":"model","connectionId":connection["connection"]["connectionId"],
                "modelId":model,"thinkingLevel":"high"});
            if round == 1 {
                let changed = call(client, "agent", "selectBackend", json!({"sessionId":session,"backend":selected("switched")})).await?;
                assert_eq!(changed["kind"], "committed", "{changed}");
            }
            let mut input = json!({"sessionId":session,"message":format!("Delegated review {round}")});
            if round == 2 { input["backend"] = selected("override"); }
            let sent = agent_call(&owner, bot_id, "send", input).await?;
            assert_eq!(sent["kind"], "queued", "{sent}");
            let mut reply = observed.recv().await.ok_or("delegated request missing")?;
            if round == 0 {
                let mut progress = client.call("agent","watchWorkerProgress".into(),json!({"parentSessionId":bot_id}),Attachments::new()).await?;
                progress.start().await?;
                assert!(matches!(progress.receive().await?,Reply::Subscribed));
                let Reply::Item {value:frame} = progress.pull().await? else {return Err("missing active worker snapshot".into());};
                assert_eq!(frame["snapshot"],true);
                assert_eq!(frame["upsert"].as_array().unwrap().len(),1);
                assert_eq!(frame["upsert"][0]["sessionId"],*session);
                let id = session.as_str().unwrap();
                let access = owner.runs.state().await.controls[id].access.upgrade().unwrap();
                reply.send_plan(tool_response("exec", json!({
                    "code":"await yield_control(); await tools.todo_write({todos:[{status:'in_progress',content:'Inspecting results'}]}); await new Promise(resolve => setTimeout(resolve, 2000));",
                    "yield_time_ms":10000
                })));
                let yielded = observed.recv().await.ok_or("missing yielded cell")?;
                let result = yielded.body()["messages"].as_array().unwrap().iter().rev()
                    .find(|message| message["role"] == "tool").and_then(|message| message["content"].as_str())
                    .ok_or("missing cell result")?;
                let status: Value = serde_json::from_str(result.lines().next().ok_or("empty cell result")?)?;
                yielded.send_plan(tool_response("wait", json!({"cell_id":status["cell_id"], "yield_time_ms":10000})));
                let mut saw_todo = false;
                reply = loop {
                    tokio::select! {
                        biased;
                        frame = progress.pull() => {
                            let Reply::Item {value} = frame? else {return Err("missing worker progress".into());};
                            for row in value["upsert"].as_array().unwrap() {
                                assert!(!matches!(row["detail"].as_str(), Some("exec" | "wait")), "{row}");
                                saw_todo |= row["detail"] == "Inspecting results";
                            }
                        }
                        next = observed.recv() => break next.ok_or("missing tool follow-up")?,
                    }
                };
                assert!(saw_todo, "worker did not project its committed checklist");
                let target = ServiceTarget::Export {name:"agent".into()};
                let services = owner.services.select_method(&target,"watchWorkerProgress")?;
                let request = services.request_with_work(
                    maka_capabilities::call::Identity::Agent {execution:access.execution().clone(),operation_id:None},
                    CancellationToken::new(), access.custody().clone()
                )?;
                let mut denied = request.subscribe_target(&target,"watchWorkerProgress".into(),json!({"parentSessionId":bot_id}),Attachments::new())?.await?;
                assert!(denied.recv().await.is_none());
                let completion = denied.completion().await;
                assert!(completion.result.is_err());
                completion.cleanup?;
                request.finish().await?;
                progress.cancel().await?;
                progress.close().await?;
            }
            let request = reply.body();
            assert_eq!(request["model"], expected, "{request}");
            if round != 4 {
                assert_eq!(request["reasoning_effort"], "high", "{request}");
                let text = request["messages"].as_array().unwrap().iter()
                    .filter_map(|message| message["content"].as_str()).collect::<Vec<_>>().join("\n");
                assert_eq!(text.matches(role).count(), 1, "{request}");
            }
            reply.reply_text("Reviewed.");
            quiescent_message(client, session.as_str().unwrap(), &sent["messageId"]).await?;
        }
        drop(respond);
        Ok(())
    }).await;
    provider.shutdown().await;
    let errors = tokio::time::timeout(Duration::from_secs(30), rig.finish()).await?;
    result??;
    assert!(errors.is_empty(), "cleanup: {errors:?}");
    Ok(())
}

/// A watch the Bot can no longer route must still report its worker: an unreadable
/// record and one naming the Bot's previous workspace are both refreshed in place.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bot_wakes_for_unreadable_and_stale_worker_watches() -> TestResult<()> {
    let mut rig = Rig::new()?;
    let base = rig.directory.path().to_path_buf();
    let mut provider = MockAiBuilder::new().interactive(4).start().await?;
    let boot = bootstrap_with(&base, provider.base_url(), |config| {
        config["bot"] = json!(true);
        config["scheduledTasks"] = json!(true);
        config["toolDiscovery"] = json!(true);
    })
    .await?;
    let mut observed = provider.take_interactive_rx().unwrap();
    let result: Result<TestResult<()>, _> = tokio::time::timeout(Duration::from_secs(90), async {
        attach(&mut rig, &boot).await?;
        let client = rig.client.as_ref().unwrap();
        let catalog = call(client, "settings", "connections", json!({"kind":"start"})).await?;
        let connection = call(client, "settings", "create", json!({
            "expectedCatalogRevision":catalog["revision"],
            "connection":{"slug":"bot-watch","name":"Bot watch fixture",
                "provider":{"packageId":"maka.providers","entryId":"maka.providers","scope":"profile","name":"ollama"},
                "configuration":{"baseUrl":boot.base_url},"enabled":true,"enabledModelIds":["llama3.2"],
                "modelOverrides":{"llama3.2":{"codeMode":false,"apiProtocol":"openai-chat-completions"}}}
        })).await?;
        assert_eq!(connection["kind"], "committed", "{connection}");
        let backend = json!({"kind":"model","connectionId":connection["connection"]["connectionId"],"modelId":"llama3.2"});
        let bot = call(client, "agent", "openBot", json!({})).await?;
        let bot_id = bot["sessionId"].as_str().ok_or("Bot Session missing")?.to_owned();
        let kickoff = call(client, "agent", "send", json!({
            "sessionId":&bot_id,"message":"Wait for your workers.","backend":backend
        })).await?;
        let bot_turn = observed.recv().await.ok_or("Bot request missing")?;
        assert!(has_tool(bot_turn.body(), "sleep"), "{}", bot_turn.body());

        // Delegate from the Bot's own execution while its Turn is still open.
        let owner = rig.captured.lock().unwrap().clone().ok_or("Native owner missing")?;
        let workspace = base.join("workspace");
        let corrupt = agent_call(&owner, &bot_id, "create", json!({
            "title":"Corrupted watch worker","automaticTitle":false,"labels":[],
            "workspace":{"kind":"directory","path":workspace}
        })).await?;
        let corrupt = corrupt["session"]["id"].as_str().ok_or("corrupted worker missing")?.to_owned();
        let stale = agent_call(&owner, &bot_id, "create", json!({
            "title":"Stale route worker","automaticTitle":false,"labels":[],
            "workspace":{"kind":"directory","path":workspace}
        })).await?;
        let stale = stale["session"]["id"].as_str().ok_or("stale worker missing")?.to_owned();
        let corrupt_sent = agent_call(&owner, &bot_id, "send", json!({
            "sessionId":&corrupt,"message":"First task"
        })).await?;
        let stale_sent = agent_call(&owner, &bot_id, "send", json!({
            "sessionId":&stale,"message":"Second task"
        })).await?;
        assert_eq!(corrupt_sent["kind"], "queued", "{corrupt_sent}");
        assert_eq!(stale_sent["kind"], "queued", "{stale_sent}");

        // End the Bot's Turn so a wake can start a new one.
        bot_turn.send_plan(tool_response("sleep", json!({})));
        quiescent_message(client, &bot_id, &kickoff["messageId"]).await?;

        // An older build's record no longer decodes.
        let key = format!("{}watch/{corrupt}", owner.prefix);
        let corrupted = rig
            .store
            .as_ref()
            .unwrap()
            .data_writer()?
            .write(Sql(format!(
                "UPDATE plugin_data SET value_json='{{}}' WHERE package_id='maka.bot' AND scope_id='profile' AND key='{key}'"
            )))
            .await?;
        assert_eq!(corrupted, 1, "the unreadable watch update must hit one row");

        // Moving the Bot makes the other watch name a route the Bot no longer has.
        let current = call(client, "agent", "observe", json!({"sessionId":&bot_id})).await?;
        let revision = current["session"]["revision"]
            .as_u64()
            .ok_or("session revision missing")?;
        let moved = base.join("workspace").join("moved");
        std::fs::create_dir_all(&moved)?;
        let changed = call(client, "agent", "changeSessionWorkspace", json!({
            "sessionId":&bot_id,"expectedRevision":revision,"path":moved
        })).await?;
        assert_eq!(changed["kind"], "changed", "{changed}");

        let mut woken = std::collections::BTreeSet::new();
        while woken.len() < 2 {
            let turn = observed.recv().await.ok_or("turn missing")?;
            let request = turn.body();
            if has_tool(request, "sleep") {
                let text = wake_text(request);
                assert!(text.contains("finished its latest run"), "{text}");
                let mut named = false;
                for title in ["Corrupted watch worker", "Stale route worker"] {
                    if text.contains(title) {
                        assert!(woken.insert(title), "reported twice: {text}");
                        named = true;
                    }
                }
                assert!(named, "wake named no worker: {text}");
                turn.send_plan(tool_response("sleep", json!({})));
            } else if message_text(request).contains("First task") {
                turn.reply_text("First done.");
                quiescent_message(client, &corrupt, &corrupt_sent["messageId"]).await?;
            } else {
                turn.reply_text("Second done.");
                quiescent_message(client, &stale, &stale_sent["messageId"]).await?;
            }
        }
        let extra = tokio::time::timeout(Duration::from_secs(6), observed.recv()).await;
        assert!(
            extra.is_err(),
            "worker reported more than once: {:?}",
            extra.ok().flatten().map(|turn| turn.body().to_string())
        );
        Ok(())
    })
    .await;
    provider.shutdown().await;
    let errors = tokio::time::timeout(Duration::from_secs(30), rig.finish()).await?;
    result??;
    assert!(errors.is_empty(), "cleanup: {errors:?}");
    Ok(())
}

/// A completion registered before its worker's watch went unreadable is settled only
/// after the wake pass repairs that watch, and the finished worker is reported once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bot_settles_a_completion_after_repairing_an_unreadable_watch() -> TestResult<()> {
    fn reports_task(request: &Value) -> bool {
        request["messages"].as_array().is_some_and(|messages| {
            messages.iter().any(|message| {
                message["content"]
                    .as_str()
                    .is_some_and(|content| content.contains("Your delegated task"))
            })
        })
    }

    let mut rig = Rig::new()?;
    let base = rig.directory.path().to_path_buf();
    let mut provider = MockAiBuilder::new().interactive(4).start().await?;
    let boot = bootstrap_with(&base, provider.base_url(), |config| {
        config["bot"] = json!(true);
        config["scheduledTasks"] = json!(true);
        config["toolDiscovery"] = json!(true);
    })
    .await?;
    let mut observed = provider.take_interactive_rx().unwrap();
    let result: Result<TestResult<()>, _> = tokio::time::timeout(Duration::from_secs(60), async {
        attach(&mut rig, &boot).await?;
        let client = rig.client.as_ref().unwrap();
        let catalog = call(client, "settings", "connections", json!({"kind":"start"})).await?;
        let connection = call(client, "settings", "create", json!({
            "expectedCatalogRevision":catalog["revision"],
            "connection":{"slug":"bot-completion","name":"Bot completion fixture",
                "provider":{"packageId":"maka.providers","entryId":"maka.providers","scope":"profile","name":"ollama"},
                "configuration":{"baseUrl":boot.base_url},"enabled":true,"enabledModelIds":["llama3.2"],
                "modelOverrides":{"llama3.2":{"codeMode":false,"apiProtocol":"openai-chat-completions"}}}
        })).await?;
        let backend = json!({"kind":"model","connectionId":connection["connection"]["connectionId"],"modelId":"llama3.2"});
        let bot = call(client, "agent", "openBot", json!({})).await?;
        let bot_id = bot["sessionId"].as_str().ok_or("Bot Session missing")?.to_owned();
        let kickoff = call(client, "agent", "send", json!({
            "sessionId":&bot_id,"message":"Wait for your worker.","backend":backend
        })).await?;
        let bot_turn = observed.recv().await.ok_or("Bot request missing")?;
        let owner = rig.captured.lock().unwrap().clone().ok_or("Native owner missing")?;
        let created = agent_call(&owner, &bot_id, "create", json!({
            "title":"Completion watch worker","automaticTitle":false,"labels":[],
            "workspace":{"kind":"directory","path":base.join("workspace")}
        })).await?;
        let worker = created["session"]["id"].as_str().ok_or("worker missing")?.to_owned();
        let sent = agent_call(&owner, &bot_id, "send", json!({
            "sessionId":&worker,"message":"Finish this","onComplete":"notify_caller"
        })).await?;
        assert_eq!(sent["kind"], "queued", "{sent}");
        let store = rig.store.as_ref().unwrap().clone();
        assert!(
            store.has_message_completions(&owner.prefix, &worker, &bot_id).await?,
            "the send must register a completion for its caller"
        );
        let key = format!("{}watch/{worker}", owner.prefix);
        let corrupted = rig.store.as_ref().unwrap().data_writer()?.write(Sql(format!(
            "UPDATE plugin_data SET value_json='{{}}' WHERE package_id='maka.bot' AND scope_id='profile' AND key='{key}'"
        ))).await?;
        assert_eq!(corrupted, 1, "the unreadable watch update must hit one row");

        bot_turn.send_plan(tool_response("sleep", json!({})));
        quiescent_message(client, &bot_id, &kickoff["messageId"]).await?;
        let worker_turn = observed.recv().await.ok_or("worker request missing")?;
        assert!(
            message_text(worker_turn.body()).contains("Finish this"),
            "{}",
            worker_turn.body()
        );
        worker_turn.reply_text("Finished.");
        quiescent_message(client, &worker, &sent["messageId"]).await?;

        let mut reports = 0;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            if !store
                .has_message_completions(&owner.prefix, &worker, &bot_id)
                .await?
            {
                break;
            }
            if tokio::time::Instant::now() > deadline {
                return Err("completion row was not settled after the watch repair".into());
            }
            while let Ok(turn) = observed.try_recv() {
                if reports_task(turn.body()) {
                    reports += 1;
                }
                turn.send_plan(tool_response("sleep", json!({})));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        while let Ok(turn) = observed.try_recv() {
            if reports_task(turn.body()) {
                reports += 1;
            }
            turn.send_plan(tool_response("sleep", json!({})));
        }
        assert_eq!(reports, 1, "the finished worker must be reported once");
        Ok(())
    })
    .await;
    provider.shutdown().await;
    let errors = tokio::time::timeout(Duration::from_secs(30), rig.finish()).await?;
    result??;
    assert!(errors.is_empty(), "cleanup: {errors:?}");
    Ok(())
}

pub(super) async fn agent_call(
    owner: &Owner,
    session: &str,
    method: &str,
    input: Value,
) -> TestResult<Value> {
    let access = owner
        .runs
        .state()
        .await
        .controls
        .get(session)
        .and_then(|control| control.access.upgrade())
        .ok_or("caller access missing")?;
    let target = ServiceTarget::Export {
        name: "agent".into(),
    };
    let services = owner.services.select_method(&target, method)?;
    let request = services.request_with_work(
        maka_capabilities::call::Identity::Agent {
            execution: access.execution().clone(),
            operation_id: None,
        },
        CancellationToken::new(),
        access.custody().clone(),
    )?;
    let completed = request
        .begin_mutation_target(
            &target,
            method.into(),
            input,
            Uuid::new_v4(),
            json!({"test":"agent-call"}),
            Attachments::new(),
        )?
        .await?
        .completion()
        .await;
    completed.cleanup?;
    request.finish().await?;
    match completed.reply.receipt {
        Receipt::Recorded {
            outcome:
                OperationOutcome::Returned {
                    result: OperationResult::Success { value },
                },
            cleanup: OperationCleanup::Confirmed,
        } => Ok(value),
        receipt => Err(format!("agent call did not commit: {receipt:?}").into()),
    }
}

pub(super) fn has_tool(request: &Value, name: &str) -> bool {
    request["tools"]
        .as_array()
        .is_some_and(|tools| tools.iter().any(|tool| tool["function"]["name"] == name))
}

pub(super) fn tool_response(name: &str, input: Value) -> TurnPlan {
    TurnPlan::new()
        .push_tool_call(format!("call-{name}"), name, input)
        .finish(FinishReason::ToolCalls)
}
