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

fn search(id: &str) -> TurnPlan {
    TurnPlan::new()
        .push_tool_call(id, "tool_search", json!({"query":id}))
        .finish(FinishReason::ToolCalls)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_history_reads_a_turns_steps_as_one_growing_group() -> TestResult<()> {
    let mut rig = Rig::new()?;
    let base = rig.directory.path().to_path_buf();
    let mut provider = MockAiBuilder::new().interactive(1).start().await?;
    let boot = bootstrap_with(&base, provider.base_url(), |config| {
        config["toolDiscovery"] = json!(true)
    })
    .await?;
    let mut observed = provider.take_interactive_rx().unwrap();
    let result: Result<TestResult<()>, _> = tokio::time::timeout(Duration::from_secs(60), async {
        attach(&mut rig, &boot).await?;
        let client = rig.client.as_ref().unwrap();
        let catalog = call(client, "settings", "connections", json!({"kind":"start"})).await?;
        let connection = call(client, "settings", "create", json!({
            "expectedCatalogRevision":catalog["revision"],
            "connection":{"slug":"work-groups","name":"Work groups fixture",
                "provider":{"packageId":"maka.providers","entryId":"maka.providers","scope":"profile","name":"ollama"},
                "configuration":{"baseUrl":boot.base_url},"enabled":true,"enabledModelIds":["llama3.2"],
                "modelOverrides":{"llama3.2":{"codeMode":false,"apiProtocol":"openai-chat-completions"}}}
        })).await?;
        let backend = json!({"kind":"model","connectionId":connection["connection"]["connectionId"],"modelId":"llama3.2"});
        let created = call(client, "agent", "create", json!({
            "title":"Work groups","automaticTitle":false,"labels":[],
            "workspace":{"kind":"directory","path":base.join("workspace")}
        })).await?;
        let session = created["session"]["id"].as_str().ok_or("Session missing")?;
        let sent = call(client, "agent", "send", json!({
            "sessionId":session,"message":"Search twice.","backend":backend
        })).await?;
        let history = |through: Value, position: Value, view: &str| {
            call(client, "agent", "history", json!({
                "sessionId":session,"through":through,"position":position,"includeThinking":true,"view":view
            }))
        };
        let groups = |page: &Value| -> Vec<Value> {
            page["chunks"].as_array().unwrap().iter()
                .filter(|chunk| !chunk["work"].is_null()).cloned().collect()
        };

        observed.recv().await.ok_or("first request missing")?
            .send_plan(search("first"));
        let respond = observed.recv().await.ok_or("second request missing")?;
        let tail = history(Value::Null, json!({"kind":"tail"}), "chat").await?;
        let [group] = &groups(&tail)[..] else { return Err(format!("{tail}").into()) };
        assert_eq!(group["work"]["tools"], 1, "{group}");
        assert_eq!(group["work"]["kinds"][0]["kind"], "tool", "{group}");
        assert!(tail["chunks"].as_array().unwrap().iter().all(|chunk| chunk["tool"].is_null()));

        respond.send_plan(search("second"));
        let respond = observed.recv().await.ok_or("third request missing")?;
        let through = history(Value::Null, json!({"kind":"tail"}), "chat").await?["through"].clone();
        let next = history(through.clone(), json!({"kind":"after","cursor":group["work"]["end"]}), "chat").await?;
        let [grown] = &groups(&next)[..] else { return Err(format!("{next}").into()) };
        assert_eq!(grown["position"], group["position"]);
        assert_eq!(grown["work"]["tools"], 2, "{grown}");

        let end = &grown["work"]["end"];
        let reverse = history(
            through.clone(),
            json!({"kind":"row_end", "position":end["position"], "field":end["field"]}),
            "steps",
        ).await?;
        let steps = history(through, json!({"kind":"row","position":group["position"],"field":group["field"]}), "steps").await?;
        assert_eq!(reverse["chunks"], steps["chunks"], "reverse read must include empty tool results");
        assert_eq!(reverse["after"], Value::Null);
        let mut ids: Vec<_> = steps["chunks"].as_array().unwrap().iter()
            .map(|chunk| chunk["tool"]["toolUseId"].as_str().map(str::to_owned))
            .collect::<Option<_>>().ok_or("a step is not a tool")?;
        ids.dedup();
        assert!(ids.len() == 2 && ids[0] != ids[1], "{steps}");
        assert!(steps["after"].is_null(), "{steps}");

        respond.reply_text("Done.");
        quiescent_message(client, session, &sent["messageId"]).await?;
        Ok(())
    }).await;
    provider.shutdown().await;
    let errors = tokio::time::timeout(Duration::from_secs(30), rig.finish()).await?;
    result??;
    assert!(errors.is_empty(), "cleanup: {errors:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn work_groups_page_cleanly_across_skipped_leading_steps() -> TestResult<()> {
    use maka_agent_facts::{
        artifact::ToolReturn,
        model::TextKind,
        tool_output::{AcceptedToolResult, DurableToolProjection, ToolOutput},
    };

    let mut rig = Rig::new()?;
    let result: Result<TestResult<()>, _> = tokio::time::timeout(Duration::from_secs(30), async {
        let session = rig.start().await?;
        rig.assemble(&session).await?;
        let observe = |attempt, index, text_kind, text: &str| {
            rig.append(
                vec![Fact::ModelObserved {
                    attempt,
                    index,
                    part: ModelPart::Text {
                        text_kind,
                        text: text.into(),
                        provider_options: None,
                    },
                    continuation: None,
                }],
                vec![],
            )
        };
        let accept = |tool: ToolKey| {
            let rig = &rig;
            async move {
                let out = ContentBlob::json(&ToolReturn {
                    schema_version: SCHEMA_VERSION,
                    artifacts: vec![],
                    body: ReturnedToolResult {
                        output: ToolOutput::Text("ok".into()),
                        projection: DurableToolProjection::Text { text: "ok".into() },
                        is_error: false,
                        loaded_tools: Default::default(),
                        display_budget_chars: None,
                    },
                })?;
                let acc = ContentBlob::json(&AcceptedToolResult::Local {
                    result: out.reference().clone(),
                })?;
                rig.append(
                    vec![
                        Fact::LocalToolReturned {
                            tool: tool.clone(),
                            settlement: ToolSettlement::Returned,
                            result: out.reference().clone(),
                            is_error: false,
                            cell_observation: None,
                        },
                        Fact::ToolResultAccepted {
                            tool,
                            result: acc.reference().clone(),
                            outcome: AcceptedResult::Succeeded,
                        },
                    ],
                    vec![out, acc],
                )
                .await
            }
        };

        let a1 = rig.attempt().await?;
        observe(a1, 0, TextKind::Thinking, " \n").await?;
        let (t1, _) = rig
            .tool(a1, "tool_search", "call-1", json!({"query":"1"}))
            .await?;
        observe(a1, 2, TextKind::Text, "Checking second.").await?;
        rig.finish_model_request(a1, None).await?;
        accept(t1).await?;

        let a2 = rig.attempt().await?;
        let (t2, _) = rig
            .tool(a2, "tool_search", "call-2", json!({"query":"2"}))
            .await?;
        observe(a2, 1, TextKind::Text, "Done.").await?;
        rig.finish_model_request(a2, None).await?;
        accept(t2).await?;

        let client = rig.client.as_ref().unwrap();
        let history = |through: Value, position: Value, view: &str| {
            call(
                client,
                "agent",
                "history",
                json!({
                    "sessionId": session, "through": through, "position": position,
                    "includeThinking": true, "view": view,
                }),
            )
        };
        let tail = history(Value::Null, json!({"kind":"tail"}), "chat").await?;
        let through = tail["through"].clone();
        let chunks = tail["chunks"].as_array().ok_or("missing chunks")?;
        let (g1, g2) = (&chunks[1], &chunks[3]);
        assert_ne!(
            g1["work"]["firstToolUseId"], g2["work"]["firstToolUseId"],
            "{tail}"
        );

        let before_g1 = history(
            through.clone(),
            json!({
                "kind": "before",
                "cursor": {"position": g1["position"], "field": g1["field"], "offset": 0},
            }),
            "chat",
        )
        .await?;
        assert_eq!(
            before_g1["chunks"].as_array().unwrap().len(),
            1,
            "{before_g1}"
        );
        assert!(before_g1["before"].is_null(), "{before_g1}");

        let before_g2 = history(
            through.clone(),
            json!({
                "kind": "before",
                "cursor": {"position": g2["position"], "field": g2["field"], "offset": 0},
            }),
            "chat",
        )
        .await?;
        assert_eq!(
            before_g2["chunks"].as_array().unwrap().len(),
            3,
            "{before_g2}"
        );
        assert_eq!(
            before_g2["chunks"][1]["position"], g1["position"],
            "{before_g2}"
        );

        let g1_steps = history(
            through.clone(),
            json!({"kind": "row", "position": g1["position"], "field": g1["field"]}),
            "steps",
        )
        .await?;
        let g1_rev = history(
            through.clone(),
            json!({"kind": "row_end", "position": g1["work"]["end"]["position"], "field": g1["work"]["end"]["field"]}),
            "steps",
        )
        .await?;
        assert_eq!(g1_steps["chunks"], g1_rev["chunks"], "{g1_steps} vs {g1_rev}");
        assert!(g1_steps["before"].is_null(), "{g1_steps}");
        assert!(g1_steps["after"].is_null(), "{g1_steps}");
        assert_eq!(g1_steps["chunks"].as_array().unwrap().len(), 1, "{g1_steps}");
        assert_eq!(
            g1_steps["chunks"][0]["tool"]["toolUseId"],
            g1["work"]["firstToolUseId"],
            "{g1_steps}"
        );

        let g2_steps = history(
            through.clone(),
            json!({"kind": "row", "position": g2["position"], "field": g2["field"]}),
            "steps",
        )
        .await?;
        let g2_rev = history(
            through,
            json!({"kind": "row_end", "position": g2["work"]["end"]["position"], "field": g2["work"]["end"]["field"]}),
            "steps",
        )
        .await?;
        assert_eq!(g2_steps["chunks"], g2_rev["chunks"], "{g2_steps} vs {g2_rev}");
        assert!(g2_steps["before"].is_null(), "{g2_steps}");
        assert!(g2_steps["after"].is_null(), "{g2_steps}");
        assert!(
            g2_steps["chunks"]
                .as_array()
                .unwrap()
                .iter()
                .all(|chunk| chunk["tool"]["toolUseId"] != g1["work"]["firstToolUseId"]),
            "g2 steps must not include t1's cross-group return: {g2_steps}"
        );
        assert!(
            g2_steps["chunks"]
                .as_array()
                .unwrap()
                .iter()
                .all(|chunk| chunk["tool"]["toolUseId"] == g2["work"]["firstToolUseId"]),
            "{g2_steps}"
        );
        Ok(())
    })
    .await;
    let errors = tokio::time::timeout(Duration::from_secs(30), rig.finish()).await?;
    result??;
    assert!(errors.is_empty(), "cleanup: {errors:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn work_group_steps_exclude_cross_group_returns_in_middle_and_tail() -> TestResult<()> {
    use maka_agent_facts::executor::{Output, Selection, Settings};

    let mut rig = Rig::new()?;
    let result: Result<TestResult<()>, _> = tokio::time::timeout(Duration::from_secs(30), async {
        let session = rig.start().await?;
        rig.assemble(&session).await?;
        let driver = rig.driver.as_ref().unwrap();
        let original = driver
            .state
            .frontier(driver.access.execution().run_id)
            .await?;
        let mut spec = original.spec.clone();
        let selection = Selection {
            executor: "external".into(),
            settings: Settings {
                runtime: Some("antigravity".into()),
                ..Settings::default()
            },
        };
        let descriptor = ContentBlob::json(&json!({
            "selection": selection, "import": "fixture", "member": 0, "basis": "fixture"
        }))?;
        let mut contents = vec![descriptor.clone()];
        for reference in [&spec.input, &spec.system_prompt, &spec.tool_selection] {
            contents.push(ContentBlob::new(
                driver
                    .state
                    .content(original.run, reference.clone())
                    .await?,
            ));
        }
        spec.turn_id = Uuid::new_v4().to_string();
        spec.trigger = Trigger::Message {
            message_id: Uuid::new_v4().to_string(),
        };
        spec.backend = BackendSpec::Executor {
            selection,
            descriptor: descriptor.reference().clone(),
        };
        let admitted = driver
            .state
            .admit(Admission::new(spec, at(), contents))
            .await?;
        let run = admitted.facts[0].run;
        let claim = driver.state.claim(run).await?;
        let task = ExternalTaskId::new();
        let view = driver.state.frontier(run).await?;
        let mut index = 0u64;
        let mut obs = |output: Output| {
            let current = index;
            index += 1;
            Fact::ExternalTaskObserved {
                task,
                index: current,
                model_time_ms: None,
                output,
            }
        };
        // Group 1 starts c0/c1/c2 before assistant commentary closes Group 1.
        // Group 2 has leading return (c0) -> thought -> middle return (c1) -> own tool (c3) -> tail return (c2).
        let facts = vec![
            Fact::ExternalTaskPrepared {
                task,
                descriptor: descriptor.reference().clone(),
                live_workspace: true,
            },
            Fact::ExternalTaskAdmitted { task },
            obs(Output::ToolStart {
                tool_call_id: "c0".into(),
                name: "run_command".into(),
                input: json!({"CommandLine": "cargo clippy"}),
            }),
            obs(Output::ToolStart {
                tool_call_id: "c1".into(),
                name: "run_command".into(),
                input: json!({"CommandLine": "cargo check"}),
            }),
            obs(Output::ToolStart {
                tool_call_id: "c2".into(),
                name: "run_command".into(),
                input: json!({"CommandLine": "cargo test"}),
            }),
            obs(Output::OutputDelta {
                message_id: "m1".into(),
                text: "Running clippy, check, and test.".into(),
            }),
            obs(Output::ToolResult {
                tool_call_id: "c0".into(),
                text: "clippy failed".into(),
                is_error: true,
                details: None,
            }),
            obs(Output::ThinkingDelta {
                message_id: "t1".into(),
                text: "Inspecting failure.".into(),
            }),
            obs(Output::ToolResult {
                tool_call_id: "c1".into(),
                text: "check ok".into(),
                is_error: false,
                details: None,
            }),
            obs(Output::ToolStart {
                tool_call_id: "c3".into(),
                name: "read_file".into(),
                input: json!({"Path": "src/lib.rs"}),
            }),
            obs(Output::ToolResult {
                tool_call_id: "c3".into(),
                text: "fn main() {}".into(),
                is_error: false,
                details: None,
            }),
            obs(Output::ToolResult {
                tool_call_id: "c2".into(),
                text: "test ok".into(),
                is_error: false,
                details: None,
            }),
        ];
        driver
            .state
            .append(
                &claim,
                (&view).into(),
                facts.into_iter().map(|fact| Change::new(fact, at())).collect(),
                vec![],
            )
            .await?;

        let client = rig.client.as_ref().unwrap();
        let history = |through: Value, position: Value, view: &str| {
            call(
                client,
                "agent",
                "history",
                json!({
                    "sessionId": session, "through": through, "position": position,
                    "includeThinking": true, "view": view,
                }),
            )
        };
        let tail = history(Value::Null, json!({"kind":"tail"}), "chat").await?;
        let through = tail["through"].clone();
        let chunks = tail["chunks"].as_array().ok_or("missing chunks")?;
        let g1 = chunks
            .iter()
            .find(|chunk| !chunk["work"].is_null())
            .ok_or("missing first work group")?;
        let g2 = chunks
            .iter()
            .filter(|chunk| !chunk["work"].is_null())
            .nth(1)
            .ok_or("missing second work group")?;
        assert_eq!(g2["work"]["thoughts"], 1, "{g2}");
        assert_eq!(g2["work"]["tools"], 1, "{g2}");

        let forward = history(
            through.clone(),
            json!({"kind": "row", "position": g2["position"], "field": g2["field"]}),
            "steps",
        )
        .await?;
        let reverse = history(
            through,
            json!({"kind": "row_end", "position": g2["work"]["end"]["position"], "field": g2["work"]["end"]["field"]}),
            "steps",
        )
        .await?;
        assert_eq!(forward["chunks"], reverse["chunks"], "{forward} vs {reverse}");
        assert!(forward["before"].is_null(), "{forward}");
        assert!(forward["after"].is_null(), "{forward}");
        assert!(reverse["before"].is_null(), "{reverse}");
        assert!(reverse["after"].is_null(), "{reverse}");
        let ids: Vec<_> = forward["chunks"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|chunk| chunk["tool"]["toolUseId"].as_str())
            .collect();
        assert!(!ids.is_empty(), "{forward}");
        assert!(
            ids.iter().all(|id| *id == ids[0]),
            "only group 2's own tool should appear: {forward}"
        );
        assert_ne!(
            ids[0],
            g1["work"]["firstToolUseId"].as_str().unwrap(),
            "{forward}"
        );
        Ok(())
    })
    .await;
    let errors = tokio::time::timeout(Duration::from_secs(30), rig.finish()).await?;
    result??;
    assert!(errors.is_empty(), "cleanup: {errors:?}");
    Ok(())
}
