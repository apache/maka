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

use super::{
    prompt_tests::{open_baka_on, send_baka},
    *,
};
use crate::owner::settings_test_support::{
    Boundary, Script, last_baka_user, last_tool, mock_ai, reply, tool_call,
};
use serde_json::json;
use std::sync::atomic::Ordering;

#[tokio::test]
async fn worker_delivery_keeps_the_original_answer_across_reactivation_without_waking_baka() {
    let (script, started, release) = Script::new();
    let answer = format!(
        "1. first.rs\n2. second.rs\n\n{}\n\n    last line",
        "中".repeat(1800)
    );
    let expected = answer.clone();
    let mock = mock_ai(script.clone(), move |script, req, n| {
        let answer = answer.clone();
        async move {
            if !req.tools.iter().any(|tool| tool.name == SLEEP) {
                script.pause().await;
                return reply(&answer);
            }
            if let Some(id) = script.target.lock().await.take() {
                return tool_call(
                    format!("send-{n}"),
                    "SessionSend",
                    json!({
                        "sessionId":id,"message":"List changed files","onComplete":"deliver_to_user"
                    }),
                );
            }
            for message in &req.messages {
                if message.text.contains("<delivered_worker_answers>") {
                    script.outputs.lock().await.push(message.text.clone());
                }
            }
            tool_call(format!("sleep-{n}"), SLEEP, json!({}))
        }
    })
    .await;
    let mut fx = Boundary::open(mock, true).await;
    let baka = open_baka_on(&fx).await;
    let worker = fx.create_session_with_tools("file list", &[]).await;
    fx.mutate(
        "changeBakaWorkItem",
        json!({"kind":"adopt","sessionId":worker,"mode":"delegated"}),
    )
    .await;
    *script.target.lock().await = Some(worker.clone());
    let sent = send_baka(&fx, &baka, "List files").await;
    fx.wait_done(&baka, &sent).await;
    tokio::time::timeout(std::time::Duration::from_secs(10), started)
        .await
        .unwrap_or_else(|_| panic!("no worker started"))
        .unwrap();
    let before = fx.query("observe", json!({"sessionId":baka})).await;
    let calls = script.calls.load(Ordering::SeqCst);
    let gate = fx.owner.producer_gate.lock().await;
    let registered = fx
        .owner
        .store
        .message_completions_for_recipient(&fx.owner.prefix, &worker, &baka, None)
        .await
        .unwrap()
        .entries;
    assert_eq!(registered.len(), 1);
    release.send(()).unwrap();
    fx.wait_done(&worker, &json!({"messageId":registered[0].message_id}))
        .await;
    fx.owner
        .deliver_completion_batch(registered.clone(), now())
        .await
        .unwrap();
    fx.owner
        .deliver_completion_batch(registered, now())
        .await
        .unwrap();
    drop(gate);
    fx.reactivate_baka(true).await;
    fx.owner
        .run_completion_delivery_pass()
        .await
        .unwrap()
        .unwrap();
    fx.owner.run_baka_wake_pass().await.unwrap().unwrap();
    let page = fx.query("bakaOutbox", json!({"sessionId":baka})).await;
    assert_eq!(page["through"], 1, "{page} {:?}", script.all().await);
    let message = &page["messages"][0];
    assert_eq!(message["text"], expected);
    assert_eq!(message["replyToMessageId"], sent["messageId"]);
    assert!(message["turnId"].is_string());
    assert_eq!(message["workerResult"]["sessionId"], worker);
    let head = fx
        .query("bakaOutbox", json!({"sessionId":baka,"limit":0}))
        .await;
    assert_eq!(head["firstUnreadWorkerSequence"], 1);
    assert_eq!(head["messages"], json!([]));
    let run = fx.query("observe", json!({"sessionId":worker})).await["latestRunId"].clone();
    assert_eq!(message["workerResult"]["runId"], run);
    let origin = &message["workerResult"];
    assert!(origin["through"].as_u64().unwrap() >= origin["row"]["sequence"].as_u64().unwrap());
    assert_eq!(
        fx.query("observe", json!({"sessionId":baka})).await["latestRunId"],
        before["latestRunId"]
    );
    assert_eq!(script.calls.load(Ordering::SeqCst), calls);
    let items = fx.owner.baka_work_items().await.unwrap();
    let task = items
        .items
        .iter()
        .find(|item| item.members[0].session_id == worker)
        .unwrap();
    assert_eq!(task.bucket, WorkBucket::Done);
    assert!(!task.members[0].archived);
    let follow = send_baka(&fx, &baka, "Why did the second file change?").await;
    fx.wait_done(&baka, &follow).await;
    assert_eq!(
        script.count("second.rs").await,
        1,
        "{:?}",
        script.all().await
    );
    assert_eq!(script.count("last line").await, 1);
    assert_eq!(script.count(run.as_str().unwrap()).await, 1);
    fx.shutdown().await;
}

#[tokio::test]
async fn worker_delivery_during_another_turn_does_not_steer_and_keeps_a_readable_source() {
    read_during_other_turn(None).await;
}

#[tokio::test]
async fn worker_delivery_is_available_to_a_busy_user_steer_once() {
    read_during_other_turn(Some("steer")).await;
}

#[tokio::test]
async fn worker_delivery_survives_withdrawal_and_an_edited_promoted_steer() {
    read_during_other_turn(Some("queue")).await;
}

async fn read_during_other_turn(delivery: Option<&str>) {
    let steer = delivery.is_some();
    let (script, started, release) = Script::new();
    let (busy, entered, resume) = Script::new();
    let expected = format!(
        "    1. alpha\n    2. beta\n{}\n    final line",
        "🌊测".repeat(3200)
    );
    let original = expected.clone();
    let mock = mock_ai(script.clone(), move |script, req, n| {
        let busy = busy.clone();
        let original = original.clone();
        async move {
            if !req.tools.iter().any(|tool| tool.name == SLEEP) {
                if last_baka_user(&req).contains("next assignment") {
                    return reply("different answer");
                }
                script.pause().await;
                return reply(&original);
            }
            if let Some(id) = script.target.lock().await.take() {
                return tool_call(
                    format!("send-{n}"),
                    "SessionSend",
                    json!({
                        "sessionId":id,"message":"publish list","onComplete":"deliver_to_user"
                    }),
                );
            }
            if last_baka_user(&req).contains("separate question") {
                busy.pause().await;
            }
            if last_baka_user(&req).contains("check context") {
                let count: usize = req
                    .messages
                    .iter()
                    .map(|m| m.text.matches("<delivered_worker_answers>").count())
                    .sum();
                script
                    .outputs
                    .lock()
                    .await
                    .push(format!("delivery envelopes: {count}"));
            }
            if last_baka_user(&req).contains("read the original") && n < 18 {
                let record = req.messages.iter().find_map(|m| {
                    let raw = m
                        .text
                        .split_once("<delivered_worker_answers>\n")?
                        .1
                        .split_once("\n</delivered_worker_answers>")?
                        .0;
                    let records: Value = serde_json::from_str(raw).ok()?;
                    records[0].get("text").is_none().then(|| records[0].clone())
                });
                let previous =
                    last_tool(&req).and_then(|raw| serde_json::from_str::<Value>(raw).ok());
                // SessionRead can archive a large transcript. Follow the ordinary
                // Read continuation just as Baka would when inspecting a long row.
                if let Some(page) = previous.as_ref() {
                    let next = if page["kind"] == "maka.archived_tool_result" {
                        &page["page"]["next"]
                    } else if page["kind"] == "completed" {
                        &page["value"]["next"]
                    } else {
                        &Value::Null
                    };
                    if next.is_object() {
                        return tool_call(format!("archive-{n}"), "Read", next.clone());
                    }
                }
                let read = match previous {
                    None if last_tool(&req).is_none() => record.map(|r| r["read"].clone()),
                    Some(page) if page.get("totalBytes").is_some() => page
                        .get("next")
                        .filter(|v| v.is_object())
                        .cloned()
                        .or_else(|| record.map(|r| r["trace"]["input"].clone())),
                    _ => None,
                };
                if let Some(input) = read.filter(|v| v.is_object()) {
                    return tool_call(format!("read-{n}"), "SessionRead", input);
                }
            }
            tool_call(format!("sleep-{n}"), SLEEP, json!({}))
        }
    })
    .await;
    let fx = Boundary::open_baka_with_decisions_and_scheduled_tasks(mock, None).await;
    let baka = open_baka_on(&fx).await;
    let worker = fx.create_session_with_tools("long answer", &[]).await;
    fx.mutate(
        "changeBakaWorkItem",
        json!({"kind":"adopt","sessionId":worker}),
    )
    .await;
    let gate = fx.owner.producer_gate.lock().await;
    *script.target.lock().await = Some(worker.clone());
    let sent = send_baka(&fx, &baka, "fetch list").await;
    fx.wait_done(&baka, &sent).await;
    tokio::time::timeout(std::time::Duration::from_secs(15), started)
        .await
        .unwrap()
        .unwrap();
    let other = send_baka(&fx, &baka, "separate question").await;
    tokio::time::timeout(std::time::Duration::from_secs(15), entered)
        .await
        .unwrap()
        .unwrap();
    let queue = fx.owner.durable.queue();
    let before = queue.revision(baka.clone()).await.unwrap();
    let calls = script.calls.load(Ordering::SeqCst);
    let registration = fx
        .owner
        .store
        .message_completions_for_recipient(&fx.owner.prefix, &worker, &baka, None)
        .await
        .unwrap()
        .entries;
    release.send(()).unwrap();
    fx.wait_done(&worker, &json!({"messageId":registration[0].message_id}))
        .await;
    let run = fx
        .owner
        .durable
        .latest_run(worker.clone())
        .await
        .unwrap()
        .unwrap();
    let reader_run = fx
        .owner
        .durable
        .latest_run(baka.clone())
        .await
        .unwrap()
        .unwrap();
    let reader = fx
        .owner
        .session_run(&baka, reader_run)
        .await
        .unwrap()
        .unwrap();
    let identity = maka_agent_facts::durable::ExecutionIdentity {
        session_id: baka.clone(),
        turn_id: reader.spec.turn_id,
        run_id: reader_run,
    };
    fx.owner
        .claim_completion_on_session_read(&worker, &identity, run)
        .await
        .unwrap();
    fx.owner
        .deliver_completion_batch(registration, now())
        .await
        .unwrap();
    let page = fx.query("bakaOutbox", json!({"sessionId":baka})).await;
    assert_eq!(page["through"], 1);
    assert_eq!(page["messages"][0]["replyToMessageId"], sent["messageId"]);
    assert_eq!(page["messages"][0]["text"], expected);
    assert_eq!(queue.revision(baka.clone()).await.unwrap(), before);
    assert_eq!(script.calls.load(Ordering::SeqCst), calls);
    let follow = if let Some(mode) = delivery {
        let edit = async |action: Value| {
            let revision = queue.revision(baka.clone()).await.unwrap();
            let result = fx
                .mutate(
                    "editQueue",
                    json!({"sessionId":baka,"expectedRevision":revision,"edit":action}),
                )
                .await;
            assert_eq!(result["kind"], "committed", "{result}");
        };
        if mode == "queue" {
            let withdrawn = fx
                .send(&baka, json!({"message":"discard this","delivery":"queue"}))
                .await;
            // Freeze an admission candidate but withdraw it before its queue CAS.
            // A live steer interrupts the mock request immediately, racing the edit.
            let mut pending = queue.read(baka.clone()).await.unwrap();
            assert!(
                fx.owner
                    .prepare_steering_delivery(&baka, &mut pending)
                    .await
                    .unwrap()
                    .is_some()
            );
            edit(json!({"kind":"retract","messageId":withdrawn["messageId"]})).await;
        }
        let message = if mode == "queue" {
            "placeholder"
        } else {
            "read the original"
        };
        let sent = fx
            .send(&baka, json!({"message":message,"delivery":mode}))
            .await;
        if mode == "queue" {
            edit(json!({"kind":"update","messageId":sent["messageId"],"message":"read the original"})).await;
            edit(json!({"kind":"promote","messageId":sent["messageId"]})).await;
        }
        Some(sent)
    } else {
        None
    };
    // Steering can cancel the in-flight request before the mock is released.
    if resume.send(()).is_err() {
        assert!(steer, "the unsteered request must stay live");
    }
    fx.wait_done(&baka, &other).await;
    let next = fx
        .send(
            &worker,
            json!({"message":"next assignment","backend":fx.backend()}),
        )
        .await;
    fx.wait_done(&worker, &next).await;
    assert_ne!(
        fx.owner.durable.latest_run(worker.clone()).await.unwrap(),
        Some(run)
    );
    let follow = if let Some(follow) = follow {
        assert_eq!(
            fx.owner.durable.latest_run(baka.clone()).await.unwrap(),
            Some(reader_run)
        );
        let next = send_baka(&fx, &baka, "check context").await;
        fx.wait_done(&baka, &next).await;
        follow
    } else {
        send_baka(&fx, &baka, "read the original").await
    };
    tokio::time::timeout(
        std::time::Duration::from_secs(60),
        fx.wait_done(&baka, &follow),
    )
    .await
    .expect("Baka did not finish reading the delivery and its Worker history");
    let responses = script.all().await;
    if steer {
        assert!(responses.iter().any(|text| text == "delivery envelopes: 1"));
    }
    let pages: Vec<Value> = responses
        .iter()
        .filter_map(|s| serde_json::from_str::<Value>(s).ok())
        .filter(|p| p.get("totalBytes").is_some())
        .collect();
    assert!(
        pages.len() > 1,
        "{:?}",
        responses
            .iter()
            .map(|s| s.chars().take(120).collect::<String>())
            .collect::<Vec<_>>()
    );
    let joined = pages
        .iter()
        .map(|p| p["text"].as_str().unwrap())
        .collect::<String>();
    assert_eq!(joined, expected);
    let mut history = String::new();
    for response in &responses {
        let Ok(value) = serde_json::from_str::<Value>(response) else {
            continue;
        };
        if value.get("transcript").is_some() {
            history = response.clone();
            break;
        }
        if value["kind"] == "maka.archived_tool_result" {
            assert_eq!(value["toolName"], "SessionRead");
            history.push_str(value["page"]["content"].as_str().unwrap());
        } else if let Some(content) = value["value"]["content"].as_str() {
            history.push_str(content);
        }
    }
    let record = serde_json::from_str::<Value>(&history).unwrap_or_else(|error| {
        panic!(
            "missing or incomplete Worker history ({error}): {:?}",
            responses
                .iter()
                .map(|s| s.chars().take(125).collect::<String>())
                .collect::<Vec<_>>()
        )
    });
    let trace = record["transcript"]["items"].as_array().unwrap();
    assert!(trace.iter().any(|entry| {
        entry["role"] == "assistant"
            && entry["text"]
                .as_str()
                .is_some_and(|s| s.contains("2. beta"))
    }));
    assert!(
        trace
            .iter()
            .all(|entry| entry["text"] != "different answer")
    );
    drop(gate);
    fx.shutdown().await;
}

#[tokio::test]
async fn worker_delivery_declines_ambiguous_or_non_delegated_publications() {
    let script = Arc::new(Script::default());
    let mock = mock_ai(script.clone(), |script, req, n| async move {
        if !req.tools.iter().any(|tool| tool.name == SLEEP) {
            return reply("See [result](attachment:worker-only)");
        }
        if let Some(id) = script.target.lock().await.take() {
            return tool_call(
                format!("send-{n}"),
                "SessionSend",
                json!({
                    "sessionId":id,"message":"fetch result","onComplete":"deliver_to_user"
                }),
            );
        }
        tool_call(format!("sleep-{n}"), SLEEP, json!({}))
    })
    .await;
    let fx = Boundary::open(mock, true).await;
    let baka = open_baka_on(&fx).await;
    let worker = fx.create_session_with_tools("private result", &[]).await;
    let gate = fx.owner.producer_gate.lock().await;
    let ask = async || {
        *script.target.lock().await = Some(worker.clone());
        let sent = send_baka(&fx, &baka, "fetch result").await;
        fx.wait_done(&baka, &sent).await;
    };
    ask().await;
    assert!(
        fx.owner
            .durable
            .latest_run(worker.clone())
            .await
            .unwrap()
            .is_none()
    );
    fx.mutate(
        "changeBakaWorkItem",
        json!({"kind":"adopt","sessionId":worker,"mode":"direct"}),
    )
    .await;
    ask().await;
    assert!(
        fx.owner
            .durable
            .latest_run(worker.clone())
            .await
            .unwrap()
            .is_none()
    );
    fx.mutate(
        "changeBakaWorkItem",
        json!({"kind":"set_mode","id":worker,"mode":"delegated"}),
    )
    .await;
    ask().await;
    let registration = fx
        .owner
        .store
        .message_completions_for_recipient(&fx.owner.prefix, &worker, &baka, None)
        .await
        .unwrap()
        .entries;
    assert_eq!(registration.len(), 1, "{:?}", script.all().await);
    fx.wait_done(&worker, &json!({"messageId":registration[0].message_id}))
        .await;
    fx.owner
        .deliver_completion_batch(registration, now())
        .await
        .unwrap();
    let page = fx.query("bakaOutbox", json!({"sessionId":baka})).await;
    assert_eq!(page["through"], 0);
    let run = fx
        .owner
        .durable
        .latest_run(worker.clone())
        .await
        .unwrap()
        .unwrap();
    let id = crate::owner::completions::finished_run_identity(&worker, run);
    assert!(
        fx.owner
            .durable
            .queue()
            .entry(baka.clone(), maka_agent_state::queue::RequestId(id))
            .await
            .unwrap()
            .is_some()
    );
    drop(gate);
    fx.shutdown().await;
}

#[tokio::test]
async fn worker_delivery_preserves_errors_and_approvals_and_expires_on_takeover() {
    use crate::owner::completions::{finished_run_identity, interaction_attention_identity};
    use maka_mock_ai::{HttpErrorSpec, TurnPlan};

    for case in ["error", "approval", "takeover", "steer"] {
        let (script, started, release) = Script::new();
        let (manager, dispatched, resume) = Script::new();
        let mock = mock_ai(script.clone(), move |script, req, n| {
            let manager = manager.clone();
            async move {
                if req.tools.iter().any(|t| t.name == SLEEP) {
                    if let Some(id) = script.target.lock().await.take() {
                        return tool_call(
                            format!("send-{n}"),
                            "SessionSend",
                            json!({
                                "sessionId": id,
                                "message": "look up the project",
                                "onComplete": "deliver_to_user"
                            }),
                        );
                    }
                    if case == "steer" {
                        manager.pause().await;
                    }
                    return tool_call(format!("sleep-{n}"), SLEEP, json!({}));
                }
                script.pause().await;
                match case {
                    "error" => Some(TurnPlan::http_error(HttpErrorSpec::new(
                        400,
                        "invalid_request_error",
                        "cannot run",
                    ))),
                    "approval" if last_tool(&req).is_none() => {
                        tool_call("read".into(), "NeedsApproval", json!({}))
                    }
                    _ => reply("finished work"),
                }
            }
        })
        .await;
        let fx = Boundary::open_baka_with_decisions_and_scheduled_tasks(mock, None).await;
        let baka = open_baka_on(&fx).await;
        let worker = fx
            .create_session_with_tools("private job", &["NeedsApproval"])
            .await;
        fx.mutate(
            "changeBakaWorkItem",
            json!({"kind":"adopt","sessionId":worker}),
        )
        .await;
        let gate = fx.owner.producer_gate.lock().await;
        *script.target.lock().await = Some(worker.clone());
        let sent = send_baka(&fx, &baka, "look up the project").await;
        if case == "steer" {
            tokio::time::timeout(std::time::Duration::from_secs(15), dispatched)
                .await
                .unwrap()
                .unwrap();
            let run = fx
                .owner
                .durable
                .latest_run(baka.clone())
                .await
                .unwrap()
                .unwrap();
            let extra = fx
                .send(
                    &baka,
                    json!({"message":"Review it with me first", "delivery":"steer"}),
                )
                .await;
            resume.send(()).unwrap();
            fx.wait_done(&baka, &extra).await;
            assert_eq!(
                fx.owner.durable.latest_run(baka.clone()).await.unwrap(),
                Some(run)
            );
        }
        fx.wait_done(&baka, &sent).await;
        tokio::time::timeout(std::time::Duration::from_secs(15), started)
            .await
            .unwrap()
            .unwrap();
        let entries = fx
            .owner
            .store
            .message_completions_for_recipient(&fx.owner.prefix, &worker, &baka, None)
            .await
            .unwrap()
            .entries;
        assert_eq!(entries.len(), 1);
        if case == "takeover" {
            for mode in ["direct", "delegated"] {
                fx.mutate(
                    "changeBakaWorkItem",
                    json!({"kind":"set_mode","id":worker,"mode":mode}),
                )
                .await;
            }
        }
        release.send(()).unwrap();
        let request = if case == "approval" {
            Some(fx.pending_request(&worker, "service_approval").await)
        } else {
            fx.wait_idle(&worker).await;
            None
        };
        let run = fx
            .owner
            .durable
            .latest_run(worker.clone())
            .await
            .unwrap()
            .unwrap();
        fx.owner
            .deliver_completion_batch(entries, now())
            .await
            .unwrap();
        assert_eq!(
            fx.query("bakaOutbox", json!({"sessionId":baka})).await["through"],
            0,
            "{case}"
        );
        let id = match &request {
            Some(req) => interaction_attention_identity(&worker, run, req),
            None => finished_run_identity(&worker, run),
        };
        if case != "takeover" {
            assert!(
                fx.owner
                    .durable
                    .queue()
                    .entry(baka.clone(), maka_agent_state::queue::RequestId(id))
                    .await
                    .unwrap()
                    .is_some(),
                "{case}"
            );
        }
        if let Some(req) = request {
            fx.respond(&worker, &req, "deny").await;
            fx.wait_idle(&worker).await;
        }
        drop(gate);
        fx.shutdown().await;
    }
}

#[tokio::test]
async fn worker_delivery_matches_parallel_results_to_a_single_request_in_completion_order() {
    let (script, started, release) = Script::new();
    let targets = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let dispatch = targets.clone();
    let mock = mock_ai(script.clone(), move |script, req, n| {
        let dispatch = dispatch.clone();
        async move {
            if !req.tools.iter().any(|t| t.name == SLEEP) {
                if last_baka_user(&req).contains("first task") {
                    script.pause().await;
                    return reply("first response");
                }
                return reply("second response");
            }
            if let Some(session) = dispatch.lock().unwrap().pop() {
                let task = if n == 0 { "first task" } else { "second task" };
                return tool_call(
                    format!("send-{n}"),
                    "SessionSend",
                    json!({
                        "sessionId":session,"message":task,"onComplete":"deliver_to_user",
                    }),
                );
            }
            if let Some(data) = req.messages.iter().find_map(|message| {
                message
                    .text
                    .split_once("<delivered_worker_answers>\n")?
                    .1
                    .split_once("\n</delivered_worker_answers>")
                    .map(|(json, _)| json.to_owned())
            }) {
                script.outputs.lock().await.push(data);
            }
            tool_call(format!("sleep-{n}"), SLEEP, json!({}))
        }
    })
    .await;
    let fx = Boundary::open(mock, true).await;
    let baka = open_baka_on(&fx).await;
    let first = fx.create_session_with_tools("first", &[]).await;
    let second = fx.create_session_with_tools("second", &[]).await;
    for worker in [&second, &first] {
        fx.mutate(
            "changeBakaWorkItem",
            json!({"kind":"adopt","sessionId":worker}),
        )
        .await;
        targets.lock().unwrap().push(worker.clone());
    }
    let sent = send_baka(&fx, &baka, "run both jobs").await;
    fx.wait_done(&baka, &sent).await;
    let published = async |n: u64| {
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            loop {
                let page = fx.query("bakaOutbox", json!({"sessionId":baka})).await;
                if page["through"].as_u64().unwrap() >= n {
                    return page["messages"].clone();
                }
                tokio::time::sleep(std::time::Duration::from_millis(40)).await;
            }
        })
        .await
        .unwrap()
    };
    tokio::time::timeout(std::time::Duration::from_secs(20), started)
        .await
        .unwrap()
        .unwrap();
    let fast = published(1).await;
    assert_eq!(fast[0]["workerResult"]["sessionId"], second);
    assert_eq!(fast[0]["text"], "second response");
    let calls = script.calls.load(Ordering::SeqCst);
    release.send(()).unwrap();
    let messages = published(2).await;
    fx.owner.run_baka_wake_pass().await.unwrap().unwrap();
    assert_eq!(script.calls.load(Ordering::SeqCst), calls);
    assert_eq!(messages.as_array().unwrap().len(), 2);
    assert_eq!(messages[1]["workerResult"]["sessionId"], first);
    assert_eq!(messages[1]["text"], "first response");
    for m in messages.as_array().unwrap() {
        assert_eq!(m["replyToMessageId"], sent["messageId"]);
        assert_eq!(m["turnId"], fast[0]["turnId"]);
    }
    let follow = send_baka(&fx, &baka, "compare both results").await;
    fx.wait_done(&baka, &follow).await;
    let notes = script.all().await;
    let delivered = notes
        .iter()
        .filter_map(|v| serde_json::from_str::<Value>(v).ok())
        .find(|v| v.is_array())
        .unwrap();
    for i in 0..2 {
        assert_eq!(delivered[i]["text"], messages[i]["text"]);
        assert_eq!(delivered[i]["worker"], messages[i]["workerResult"]);
    }
    fx.shutdown().await;
}

#[tokio::test]
async fn worker_delivery_backlog_consumes_oldest_first_with_a_per_input_budget() {
    use maka_agent_facts::durable::{FactId, RunId};
    let (script, _, _) = Script::new();
    let mock = mock_ai(script.clone(), |script, req, n| async move {
        if let Some(batch) = req.messages.iter().rev().find_map(|message| {
            message
                .text
                .split_once("<delivered_worker_answers>\n")?
                .1
                .split_once("\n</delivered_worker_answers>")
                .map(|(data, _)| data.to_owned())
        }) {
            script.outputs.lock().await.push(batch);
        }
        tool_call(format!("sleep-{n}"), SLEEP, json!({}))
    })
    .await;
    let fx = Boundary::open(mock, true).await;
    let session = open_baka_on(&fx).await;
    let mut entries = vec![];
    for sequence in 1..=33u64 {
        let run = RunId::new();
        let worker = format!("job-{sequence}");
        let result = BakaWorkerResult {
            root_id: fx.owner.data_source.state_domain.clone(),
            session_id: worker.clone(),
            run_id: run,
            title: worker.clone(),
            dispatch_id: format!("task-{sequence}"),
            row: maka_agent_facts::history::HistoryRowAddress::Live {
                sequence: 1,
                fact: FactId::new(),
                item_index: 0,
            },
            through: 1,
        };
        let answer = json!({
            "sequence":sequence,"at":100+sequence,"index":0,
            "messageId":delivery::delivery_id(&worker,run),"turnId":"turn",
            "workerResult":result,"text":"x".repeat(1024),
        });
        entries.push(Baka::mutation(message_key(&session, sequence), None, &answer).unwrap());
        entries.push(
            Baka::mutation(
                format!("{}{session}/{sequence:020}", delivery::PENDING),
                None,
                &sequence,
            )
            .unwrap(),
        );
    }
    entries.push(
        Baka::mutation(
            head_key(&session),
            None,
            &Head {
                through: 33,
                ..Head::default()
            },
        )
        .unwrap(),
    );
    fx.owner.baka.storage.batch(entries).await.unwrap();
    for question in ["first page", "remaining answers"] {
        let sent = send_baka(&fx, &session, question).await;
        fx.wait_done(&session, &sent).await;
    }
    let batches: Vec<Vec<Value>> = script
        .all()
        .await
        .iter()
        .filter_map(|s| serde_json::from_str(s).ok())
        .collect();
    assert_eq!(batches.iter().map(Vec::len).collect::<Vec<_>>(), [32, 1]);
    for (i, item) in batches.iter().flatten().enumerate() {
        assert_eq!(item["sequence"], i + 1);
        assert_eq!(item.get("text").is_some(), i < 16 || i == 32);
        assert!(item["read"]["messageId"].is_string());
    }
    fx.shutdown().await;
}
