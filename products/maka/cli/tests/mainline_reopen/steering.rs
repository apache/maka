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
use maka_mock_ai::{
    ControlPlaneConfig, FinishReason, MockAiBuilder, ModelEntry, NormalizedRequest, Protocol,
    TurnContext, TurnEvent, TurnPlan, Usage,
};
use std::sync::atomic::AtomicUsize;

async fn seed_connection(
    sandbox: &Sandbox,
    slug: &str,
    provider: &str,
    model: &str,
    protocol: &str,
    base: String,
) -> String {
    let root = sandbox.root.clone();
    let owner = tokio::task::spawn_blocking(move || {
        maka_event_log::root::RootOwner::create(
            &root,
            &maka_event_log::root::RootNamespaces::for_current_account().unwrap(),
        )
        .unwrap()
    })
    .await
    .unwrap();
    let store = maka_config::ConfigurationStore::for_root(Arc::new(owner))
        .await
        .unwrap();
    let created = store
        .create_connection(
            serde_json::from_value(json!({
                "expectedCatalogRevision": 0,
                "connection": {
                    "slug": slug,
                    "name": format!("{slug} loopback"),
                    "provider": {
                        "packageId": "maka.providers",
                        "entryId": "maka.providers",
                        "scope": "profile",
                        "name": provider
                    },
                    "configuration": { "baseUrl": base },
                    "enabled": true,
                    "enabledModelIds": [model],
                    "modelOverrides": { (model): { "codeMode": false, "apiProtocol": protocol } }
                }
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    store.shutdown().await.unwrap();
    let maka_agent_facts::configuration::CatalogMutationResult::Committed {
        connection: Some(connection),
        ..
    } = created
    else {
        panic!("fixture connection was not committed: {created:?}");
    };
    connection.connection_id
}

async fn save_fixture_credential(client: &Client, connection_id: &str) {
    let detail = call(
        client,
        "settings",
        "connection",
        json!({"connectionId": connection_id}),
        Attachments::new(),
    )
    .await;
    let secret: Arc<dyn ReadResource> = Arc::new(FixtureKey);
    let saved = call(
        client,
        "settings",
        "saveCredential",
        json!({"expected": detail["target"], "expectedCredential": null}),
        Attachments::from([("secret".into(), secret)]),
    )
    .await;
    assert_eq!(saved["kind"], "saved");
}

async fn steering(prefix: bool) {
    let provider = if prefix { "openai" } else { "anthropic" };
    let model = if prefix {
        "gpt-4.1"
    } else {
        "claude-sonnet-4-5"
    };
    let protocol = if prefix {
        "openai-responses"
    } else {
        "anthropic-messages"
    };
    let sandbox = Sandbox::new().await.unwrap();
    let (requests, mut received) = mpsc::unbounded_channel();
    let count = Arc::new(AtomicUsize::new(0));
    let retired_first = CancellationToken::new();
    let retired_second = CancellationToken::new();

    let server = {
        let requests = requests.clone();
        let count = count.clone();
        let retired_first = retired_first.clone();
        let retired_second = retired_second.clone();
        MockAiBuilder::new()
            .control(ControlPlaneConfig {
                models: vec![ModelEntry::simple(model)],
                ..Default::default()
            })
            .handler_fn(move |req: &NormalizedRequest, _ctx: &TurnContext| {
                let body = req.raw_body.clone();
                let prompt = body.to_string();
                if prefix {
                    assert_eq!(
                        req.protocol,
                        Protocol::OpenaiResponsesWs,
                        "Responses conversation must use its primary WebSocket transport"
                    );
                    let main =
                        prompt.contains("steering-original") || prompt.contains("effect-result");
                    if !main {
                        return TurnPlan::new()
                            .with_response_id("warmup")
                            .push_text("Ready.")
                            .with_usage(Usage::new(10, 3))
                            .finish(FinishReason::Stop);
                    }
                    let phase = count.fetch_add(1, Ordering::SeqCst);
                    requests.send(body.clone()).unwrap();
                    match phase {
                        0 => {
                            let command = "printf 'once\n' >> steering-effects.log && while [ ! -f release-steering-tool ]; do sleep 0.05; done && printf 'effect-result'";
                            TurnPlan::new()
                                .with_response_id("held-response")
                                .with_on_close(retired_first.clone())
                                .push_text("accepted-prefix")
                                .push_tool_call(
                                    "steering-effect",
                                    "Shell",
                                    json!({ "command": command }),
                                )
                                .push(TurnEvent::Stall)
                        }
                        1 => {
                            assert!(prompt.contains("steering-correction"), "{body}");
                            TurnPlan::new()
                                .with_response_id("held-continuation")
                                .with_on_close(retired_second.clone())
                                .push_stream_start()
                                .push(TurnEvent::Stall)
                        }
                        2 => {
                            assert!(prompt.contains("steering-final"), "{body}");
                            TurnPlan::new()
                                .with_response_id("corrected-response")
                                .push_text("Corrected answer.")
                                .with_usage(Usage::new(10, 3))
                                .finish(FinishReason::Stop)
                        }
                        _ => panic!("original request was repeated: {body}"),
                    }
                } else {
                    assert_eq!(req.protocol, Protocol::AnthropicMessages);
                    if !prompt.contains("steering-original") {
                        return TurnPlan::new()
                            .with_response_id("steering")
                            .push_text("Ready.")
                            .with_usage(Usage::new(10, 3))
                            .finish(FinishReason::Stop);
                    }
                    count.fetch_add(1, Ordering::SeqCst);
                    requests.send(body).unwrap();
                    if prompt.contains("steering-correction") {
                        TurnPlan::new()
                            .with_response_id("steering")
                            .push_text("Corrected answer.")
                            .with_usage(Usage::new(10, 3))
                            .finish(FinishReason::Stop)
                    } else {
                        TurnPlan::stall()
                    }
                }
            })
            .start()
            .await
            .unwrap()
    };

    // Seed before Host startup so public catalog refresh cannot race the fixture's CAS.
    let connection = seed_connection(
        &sandbox,
        "steering",
        provider,
        model,
        protocol,
        server.base_url(),
    )
    .await;
    let mut host = Host::spawn(&sandbox).unwrap();
    let (mut client, _) = host.ready().await.unwrap();

    let result = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(45), async {
        save_fixture_credential(&client, &connection).await;
        let mut session_input = json!({"title":"Steering stream","automaticTitle":false,"labels":[],"tools":["Shell"],"workspace":{"kind":"directory","path":sandbox.workspace},"backend":{"kind":"model","connectionId":connection,"modelId":model,"thinkingLevel":null}});
        let created = call(
            &client,
            "agent",
            "create",
            session_input.clone(),
            Attachments::new(),
        )
        .await;
        assert_eq!(created["kind"], "created", "{created}");
        let session = created["session"]["id"].as_str().unwrap();
        let sent = call(
            &client,
            "agent",
            "send",
            json!({"sessionId":session,"message":"steering-original","delivery":"queue"}),
            Attachments::new(),
        )
        .await;
        assert!(
            matches!(sent["kind"].as_str(), Some("started" | "queued")),
            "original send rejected: {sent}"
        );
        let original = match tokio::time::timeout(Duration::from_secs(5), received.recv()).await {
            Ok(Some(body)) => body,
            other => {
                let current = work(
                    &client,
                    session,
                    json!({"kind":"message","messageId":sent["messageId"]}),
                    None,
                )
                .await;
                panic!("original provider request missing: {other:?}; work={current}");
            }
        };
        assert!(!original.to_string().contains("steering-correction"));

        if prefix {
            loop {
                if let Ok(output) =
                    tokio::fs::read_to_string(sandbox.workspace.join("steering-effects.log")).await
                    && !output.is_empty()
                {
                    assert_eq!(output, "once\n");
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        let original = work(
            &client,
            session,
            json!({"kind":"message","messageId":sent["messageId"]}),
            None,
        )
        .await;
        let run = original["execution"]["runId"].clone();
        let correction = call(
            &client,
            "agent",
            "send",
            json!({"sessionId":session,"message":"steering-correction","delivery":"steer","expectedRunId":run}),
            Attachments::new(),
        )
        .await;
        assert_eq!(correction["kind"], "queued", "{correction}");
        if prefix {
            retired_first.cancelled().await;
            assert!(
                received.try_recv().is_err(),
                "continuation must wait for the admitted tool"
            );

            session_input["title"] = json!("Independent stream");
            let peer = call(&client, "agent", "create", session_input, Attachments::new()).await;
            assert_eq!(peer["kind"], "created", "{peer}");
            let peer_session = peer["session"]["id"].as_str().unwrap();
            let peer_sent = call(
                &client,
                "agent",
                "send",
                json!({"sessionId":peer_session,"message":"independent-request","delivery":"queue"}),
                Attachments::new(),
            )
            .await;
            assert!(
                matches!(peer_sent["kind"].as_str(), Some("started" | "queued")),
                "independent send rejected: {peer_sent}"
            );
            let peer_result = work(
                &client,
                peer_session,
                json!({"kind":"message","messageId":peer_sent["messageId"]}),
                Some("completed"),
            )
            .await;
            assert_ne!(peer_result["execution"]["runId"], run);
            assert!(
                received.try_recv().is_err(),
                "the independent Run must complete before releasing the admitted tool"
            );

            tokio::fs::write(sandbox.workspace.join("release-steering-tool"), b"")
                .await
                .unwrap();
        }
        let corrected = received.recv().await.unwrap();
        let messages = corrected.to_string();
        assert_eq!(messages.matches("steering-original").count(), 1);
        assert_eq!(messages.matches("steering-correction").count(), 1);
        if prefix {
            assert!(messages.contains("effect-result"), "{messages}");
            assert!(messages.contains("accepted-prefix"), "{messages}");

            let correction = call(
                &client,
                "agent",
                "send",
                json!({"sessionId":session,"message":"steering-final","delivery":"steer","expectedRunId":run}),
                Attachments::new(),
            )
            .await;
            assert_eq!(correction["kind"], "queued", "{correction}");
            retired_second.cancelled().await;
            let final_request = received.recv().await.unwrap().to_string();
            assert_eq!(final_request.matches("steering-original").count(), 1);
            assert_eq!(final_request.matches("steering-correction").count(), 1);
            assert_eq!(final_request.matches("steering-final").count(), 1);
            assert!(
                final_request.find("steering-correction").unwrap()
                    < final_request.find("steering-final").unwrap(),
                "{final_request}"
            );
            assert!(final_request.contains("effect-result"), "{final_request}");
            assert!(final_request.contains("accepted-prefix"), "{final_request}");
        }
        let completed = work(
            &client,
            session,
            json!({"kind":"run","runId":run}),
            Some("completed"),
        )
        .await;
        assert_eq!(completed["execution"]["runId"], run);
        let expected_outcomes = if prefix {
            vec![json!("aborted"), json!("aborted"), json!("success")]
        } else {
            vec![json!("aborted"), json!("success")]
        };
        assert_eq!(
            count.load(Ordering::SeqCst),
            expected_outcomes.len(),
            "original requests must not be replayed"
        );
        let queue = call(
            &client,
            "agent",
            "queue",
            json!({"sessionId":session}),
            Attachments::new(),
        )
        .await;
        assert_eq!(queue["entries"], json!([]));
        if prefix {
            assert_eq!(
                tokio::fs::read_to_string(sandbox.workspace.join("steering-effects.log"))
                    .await
                    .unwrap(),
                "once\n"
            );
        }
        let hist = call(&client, "agent", "history", json!({"sessionId": session, "position": {"kind": "start"}, "view": "conversation"}), Attachments::new()).await;
        let turn_timing = &hist["chunks"].as_array().unwrap().iter().find(|c| c["role"] == "user").unwrap()["timing"];
        assert_eq!((&turn_timing["modelTokens"], &turn_timing["promptCache"]), (&Value::Null, &Value::Null), "aborted attempts without usage must fail closed on turn totals");
        host.quit(&mut client).await.unwrap();
        let facts = identities(&sandbox, session, &run).await;
        let outcomes: Vec<_> = facts
            .iter()
            .filter(|fact| fact["kind"] == "model_closed")
            .map(|fact| fact["outcome"].clone())
            .collect();
        assert_eq!(outcomes, expected_outcomes);
        let attempts: Vec<_> = facts
            .iter()
            .filter(|fact| fact["kind"] == "model_attempt_prepared")
            .collect();
        assert_eq!(attempts.len(), expected_outcomes.len());
        for attempt in attempts {
            assert!(
                facts.iter().any(|fact| {
                    fact["kind"] == "model_cleanup_observed"
                        && fact["attempt"] == attempt["attempt"]
                        && fact["cleanup"]["kind"] == "confirmed"
                }),
                "{facts:?}"
            );
        }
    }))
    .catch_unwind()
    .await;
    server.shutdown().await;
    host.cleanup().await.unwrap();
    match result {
        Ok(result) => {
            result.expect("steering must continue without waiting for the original model finish")
        }
        Err(payload) => std::panic::resume_unwind(payload),
    }
}

#[tokio::test]
async fn steering_cancels_pre_output_stream_and_continues_on_same_run() {
    steering(false).await;
}

#[tokio::test]
async fn steering_after_admitted_prefix_waits_for_tool_and_continues_on_same_run() {
    steering(true).await;
}

async fn assert_source(
    client: &Client,
    session: &str,
    through: &Value,
    row: &Value,
    expected: &str,
) {
    for (kind, mut offset, target) in [("after", 0, expected.len()), ("before", expected.len(), 0)]
    {
        while offset != target {
            let page = call(
                client,
                "agent",
                "source",
                json!({
                    "sessionId": session, "through": through,
                    "source": {"kind": "row", "position": row["position"]},
                    "field": "body", "position": {"kind": kind, "offset": offset}
                }),
                Attachments::new(),
            )
            .await;
            let source = &page["source"];
            assert_eq!(&page["through"], through);
            assert_eq!(source["position"], row["position"]);
            assert_eq!(source["role"], row["role"]);
            assert_eq!(source["model"], row["model"]);
            assert_eq!(source["totalBytes"], expected.len());
            let text = source["text"].as_str().unwrap();
            let start = source["offset"].as_u64().unwrap() as usize;
            let end = start + text.len();
            assert!(!text.is_empty());
            assert_eq!(text, &expected[start..end]);
            let (anchor, next) = if kind == "before" {
                (end, start)
            } else {
                (start, end)
            };
            assert_eq!(anchor, offset);
            offset = next;
        }
    }
    let lookup = json!({"through": through, "position": row["position"], "field": "body"});
    let mut input = json!({"sessionId": session, "row": lookup, "view": "source"});
    let mut offset = 0;
    loop {
        let page = call(client, "agent", "sessionRead", input, Attachments::new()).await;
        assert!(page.to_string().encode_utf16().count() <= maka_agent_facts::read::MAX_PAGE_CHARS);
        let text = page["text"].as_str().unwrap();
        assert!(!text.is_empty() && expected[offset..].starts_with(text));
        let end = offset + text.len();
        let next = (end < expected.len()).then(|| {
            let cursor = page["next"]["cursor"].as_str().unwrap();
            assert!(!cursor.is_empty());
            json!({"view": "source", "cursor": cursor})
        });
        assert_eq!(
            page,
            json!({
                "role": row["role"], "text": text, "offset": offset,
                "totalBytes": expected.len(), "next": next
            })
        );
        let Some(next) = next else {
            break;
        };
        input = next;
        offset = end;
    }
}

#[tokio::test]
async fn history_usage_and_model_time_match_between_live_and_forked_snapshot() {
    fn question() -> String {
        format!(
            "measure-history-usage\n{}done",
            "报价🍏\t\"\\\n".repeat(1024)
        )
    }

    let model = "gpt-4.1";
    let sandbox = Sandbox::new().await.unwrap();
    let step = Arc::new(AtomicUsize::new(0));
    let server = {
        let step = step.clone();
        MockAiBuilder::new()
            .control(ControlPlaneConfig {
                models: vec![ModelEntry::simple(model)],
                ..Default::default()
            })
            .handler_fn(move |req: &NormalizedRequest, _ctx: &TurnContext| {
                assert_eq!(req.protocol, Protocol::OpenaiChatCompletions);
                let prompt = req.raw_body.to_string();
                if !prompt.contains("measure-history-usage") {
                    return TurnPlan::new()
                        .push_text("Ready.")
                        .with_usage(Usage::new(10, 3))
                        .finish(FinishReason::Stop);
                }
                match step.fetch_add(1, Ordering::SeqCst) {
                    0 => TurnPlan::new()
                        .push_tool_call(
                            "usage-shell",
                            "Shell",
                            json!({ "command": "printf usage-ok" }),
                        )
                        .with_usage(
                            Usage::new(120, 25)
                                .with_cache_read(0)
                                .with_cache_creation(15)
                                .with_reasoning(10),
                        )
                        .finish(FinishReason::ToolCalls),
                    1 => {
                        assert!(prompt.contains("usage-ok"));
                        TurnPlan::new()
                            .push_text("Usage verified.")
                            .with_usage(
                                Usage::new(200, 35)
                                    .with_cache_read(80)
                                    .with_cache_creation(0),
                            )
                            .finish(FinishReason::Stop)
                    }
                    n => panic!("unexpected request #{n}"),
                }
            })
            .start()
            .await
            .unwrap()
    };

    let connection = seed_connection(
        &sandbox,
        "history-usage",
        "openai",
        model,
        "openai-chat-completions",
        server.base_url(),
    )
    .await;
    let mut host = Host::spawn(&sandbox).unwrap();
    let (mut client, _) = host.ready().await.unwrap();

    let result = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(60), async {
        save_fixture_credential(&client, &connection).await;
        let created = call(&client, "agent", "create", json!({
            "title": "History usage metrics", "automaticTitle": false, "labels": [], "tools": ["Shell"],
            "workspace": {"kind": "directory", "path": sandbox.workspace},
            "backend": {"kind": "model", "connectionId": connection, "modelId": model, "thinkingLevel": null}
        }), Attachments::new()).await;
        let session = created["session"]["id"].as_str().unwrap().to_owned();
        let sent = call(&client, "agent", "send", json!({"sessionId": session, "message": question(), "delivery": "queue"}), Attachments::new()).await;
        work(&client, &session, json!({"kind": "message", "messageId": sent["messageId"]}), Some("completed")).await;

        async fn read_turn(client: &Client, session_id: &str) -> (Value, Value, Vec<Value>) {
            let obs = call(client, "agent", "observe", json!({"sessionId": session_id}), Attachments::new()).await;
            let page = call(client, "agent", "history", json!({"sessionId": session_id, "through": obs["through"], "position": {"kind": "start"}, "view": "conversation"}), Attachments::new()).await;
            let user = page["chunks"].as_array().unwrap().iter().find(|c| c["role"] == "user").unwrap().clone();
            assert_source(client, session_id, &obs["through"], &user, &question()).await;
            let reply = page["chunks"].as_array().unwrap().iter().find(|c| c["finalOutput"] == true).unwrap();
            assert_source(client, session_id, &obs["through"], reply, "Usage verified.").await;
            let browse = call(client, "agent", "sessionRead", json!({
                "sessionId": session_id,
                "row": {"through": obs["through"], "position": reply["position"], "field": "body"}
            }), Attachments::new()).await;
            assert_eq!(browse["session"]["id"], session_id);
            assert!(browse["transcript"]["items"].as_array().unwrap().iter().any(|item| item["text"] == "Usage verified."));
            let traces = call(client, "agent", "historyRequests", json!({"sessionId": session_id, "through": obs["through"], "position": user["position"]}), Attachments::new()).await;
            (obs, user["timing"].clone(), traces["requests"].as_array().unwrap().clone())
        }

        let assert_turn = |timing: &Value, reqs: &[Value], label: &str| {
            assert_eq!(timing["modelTokens"], json!({"input_tokens": 320, "output_tokens": 60, "cache_read_tokens": 80, "cache_write_tokens": 15, "reasoning_tokens": null}), "{label}");
            assert_eq!(timing["promptCache"], json!({"inputTokens": 320, "readTokens": 80}), "{label}");
            assert_eq!((reqs.len(), &reqs[0]["finished"]["usage"]["reasoning_tokens"], &reqs[1]["finished"]["usage"]["reasoning_tokens"]), (2, &json!(10), &Value::Null));
            assert!(reqs.iter().all(|r| r["finished"]["outcome"] == "success" && r["finished"]["modelTimeMs"].as_u64().is_some()));
        };

        let (live_obs, live_timing, live_reqs) = read_turn(&client, &session).await;
        assert_turn(&live_timing, &live_reqs, "live");

        let forked = call(&client, "agent", "fork", json!({
            "sessionId": session, "expectedRevision": live_obs["session"]["revision"],
            "position": {"kind": "end"}, "title": "History usage fork", "labels": []
        }), Attachments::new()).await;
        let forked_id = forked["session"]["id"].as_str().unwrap().to_owned();
        let (_, fork_timing, fork_reqs) = read_turn(&client, &forked_id).await;
        assert_turn(&fork_timing, &fork_reqs, "fork");
        for (l, f) in live_reqs.iter().zip(fork_reqs.iter()) {
            assert_eq!((&f["finished"]["usage"], &f["finished"]["modelTimeMs"]), (&l["finished"]["usage"], &l["finished"]["modelTimeMs"]));
        }

        // Downgrade snapshot index to v5 (missing cache_read_reported), reopen Host, verify cold Backfill to v6.
        host.quit(&mut client).await.unwrap();
        let db = std::fs::read_dir(&sandbox.root).unwrap().filter_map(|e| e.ok().map(|e| e.path())).find(|p| {
            p.extension().is_some_and(|e| e == "sqlite")
                && rusqlite::Connection::open(p).ok().and_then(|c| c.query_row("SELECT 1 FROM sqlite_master WHERE type='table' AND name='agent_history_snapshot_nav_heads'", [], |_| Ok(true)).ok()).unwrap_or(false)
        }).expect("root sqlite db");
        {
            let c = rusqlite::Connection::open(&db).unwrap();
            assert!(c.execute("UPDATE agent_history_snapshot_nav_heads SET version = 5", []).unwrap() > 0);
            assert!(c.execute("UPDATE agent_history_snapshot_entries SET model_json = json_remove(model_json, '$.cache_read_reported') WHERE fact_kind = 'model_closed'", []).unwrap() >= 2);
        }
        host = Host::spawn(&sandbox).unwrap();
        let (mut reopened, _) = host.ready().await.unwrap();
        let (_, rebuilt_timing, rebuilt_reqs) = read_turn(&reopened, &forked_id).await;
        assert_turn(&rebuilt_timing, &rebuilt_reqs, "fork-v5-rebuilt");
        host.quit(&mut reopened).await.unwrap();
        let c = rusqlite::Connection::open(&db).unwrap();
        assert_eq!(c.query_row::<i64, _, _>("SELECT count(*) FROM agent_history_snapshot_entries WHERE fact_kind = 'model_closed' AND json_type(model_json, '$.cache_read_reported') IS NULL", [], |r| r.get(0)).unwrap(), 0);
    }))
    .catch_unwind()
    .await;
    server.shutdown().await;
    host.cleanup().await.unwrap();
    match result {
        Ok(result) => result.expect("history usage test timed out"),
        Err(payload) => std::panic::resume_unwind(payload),
    }
}
