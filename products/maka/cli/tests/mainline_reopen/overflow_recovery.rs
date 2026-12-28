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

use super::super::chaos_soak::{save_credential, wait_run_terminal};
use super::super::*;
use maka_mock_ai::context_overflow_error;

const MODEL: &str = "cobalt-model";
const EARLIER_ANSWER: &str = "cobalt-earlier-answer";
const NEWEST_INPUT: &str = "cobalt-newest-input";
const LATER_INPUT: &str = "cobalt-later-input";
const CHECKPOINT: &str = "cobalt-overflow-checkpoint";
const READ_CALL: &str = "cobalt-read-call";
const PROVIDER_LIMIT_BYTES: usize = 110_000;
const CONFIGURED_WINDOW: u64 = 262_144;

struct Request {
    summary: bool,
    messages: String,
}

impl Request {
    fn new(body: &Value) -> Self {
        Self {
            summary: body["tools"].as_array().is_none_or(Vec::is_empty),
            messages: body["messages"].to_string(),
        }
    }

    fn count(&self, text: &str) -> usize {
        self.messages.matches(text).count()
    }

    fn answer(&self) -> TurnPlan {
        if self.messages.len() > PROVIDER_LIMIT_BYTES {
            return TurnPlan::http_error(context_overflow_error(
                Protocol::AnthropicMessages,
                400_000,
                240_000,
            ));
        }
        let plan = TurnPlan::new().with_usage(Usage::new(100, 10));
        if self.summary {
            return plan.push_text(CHECKPOINT).finish(FinishReason::Stop);
        }
        if self.count(CHECKPOINT) == 0 {
            return plan
                .push_text(format!("{EARLIER_ANSWER} {}", "x".repeat(90_000)))
                .finish(FinishReason::Stop);
        }
        if self.count(READ_CALL) == 0 {
            return plan
                .push_tool_call(READ_CALL, "Read", json!({"path": "absent.txt"}))
                .finish(FinishReason::ToolCalls);
        }
        plan.push_text("Done.").finish(FinishReason::Stop)
    }
}

struct Recovery {
    summary: Request,
    retry: Request,
    after_tool: Request,
    later_turn: Request,
}

async fn overflow_second_turn(newest: &str) -> Recovery {
    let sandbox = Sandbox::new().await.unwrap();
    let server = MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![ModelEntry::simple(MODEL)],
            ..Default::default()
        })
        .handler_fn(|req: &NormalizedRequest, _ctx: &TurnContext| {
            Request::new(&req.raw_body).answer()
        })
        .start()
        .await
        .unwrap();
    let mut host = Host::spawn(&sandbox).unwrap();
    let (mut client, _) = host.ready().await.unwrap();
    let catalog = call(
        &client,
        "settings",
        "connections",
        json!({"kind": "start"}),
        Attachments::new(),
    )
    .await;
    let created = call(
        &client,
        "settings",
        "create",
        json!({
            "expectedCatalogRevision": catalog["revision"],
            "connection": {
                "slug": "overflow-recovery", "name": "Overflow recovery",
                "provider": {
                    "packageId": "maka.providers", "entryId": "maka.providers",
                    "scope": "profile", "name": "anthropic"
                },
                "configuration": {"baseUrl": server.base_url()},
                "enabled": true, "enabledModelIds": [MODEL],
                "modelOverrides": {(MODEL): {
                    "codeMode": false, "contextWindow": CONFIGURED_WINDOW,
                    "inputLimit": CONFIGURED_WINDOW, "maxOutputTokens": CONFIGURED_WINDOW
                }}
            }
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(created["kind"], "committed", "{created}");
    let connection = created["connection"]["connectionId"].as_str().unwrap();
    save_credential(&client, connection).await;
    let created = call(
        &client,
        "agent",
        "create",
        json!({
            "title": "Overflow recovery", "automaticTitle": false, "labels": [], "tools": ["Read"],
            "workspace": {"kind": "directory", "path": sandbox.workspace},
            "backend": {"kind": "model", "connectionId": connection, "modelId": MODEL, "thinkingLevel": null}
        }),
        Attachments::new(),
    )
    .await;
    let session = created["session"]["id"].as_str().unwrap();
    for message in ["cobalt-earlier-input", newest, LATER_INPUT] {
        let sent = call(
            &client,
            "agent",
            "send",
            json!({"sessionId": session, "message": message, "delivery": "queue"}),
            Attachments::new(),
        )
        .await;
        let finished = wait_run_terminal(
            &client,
            session,
            sent["messageId"].as_str().unwrap(),
            Duration::from_secs(30),
        )
        .await;
        assert_eq!(
            finished["execution"]["state"]["kind"], "completed",
            "{finished}"
        );
    }
    host.quit(&mut client).await.unwrap();
    let requests: Vec<_> = server
        .recorded_requests()
        .iter()
        .map(|request| Request::new(&request.raw_body))
        .collect();
    server.shutdown().await;
    let purposes: Vec<_> = requests.iter().map(|request| request.summary).collect();
    let Ok([_, _, summary, retry, after_tool, later_turn]) = <[Request; 6]>::try_from(requests)
    else {
        panic!("unexpected model requests, summaries: {purposes:?}");
    };
    Recovery {
        summary,
        retry,
        after_tool,
        later_turn,
    }
}

#[tokio::test]
async fn overflow_summarizes_earlier_history_and_keeps_the_newest_message() {
    let newest = format!("{} {NEWEST_INPUT}", "y".repeat(30_000));
    let recovery = overflow_second_turn(&newest).await;
    assert!(recovery.summary.summary);
    assert!(recovery.summary.count(EARLIER_ANSWER) > 0);
    assert_eq!(recovery.summary.count(NEWEST_INPUT), 0);
    for request in [&recovery.retry, &recovery.after_tool, &recovery.later_turn] {
        assert_eq!(request.count(CHECKPOINT), 1);
        assert_eq!(request.count(&newest), 1);
        assert_eq!(request.count(EARLIER_ANSWER), 0);
    }
    assert!(recovery.after_tool.count(READ_CALL) > 0);
    assert_eq!(recovery.later_turn.count(LATER_INPUT), 1);
}

#[tokio::test]
async fn overflow_summarizes_a_newest_message_too_large_to_repeat() {
    let newest = format!("{} {NEWEST_INPUT}", "y".repeat(105_000));
    let recovery = overflow_second_turn(&newest).await;
    assert!(recovery.summary.summary);
    assert!(recovery.summary.count(NEWEST_INPUT) > 0);
    for request in [&recovery.retry, &recovery.later_turn] {
        assert_eq!(request.count(CHECKPOINT), 1);
        assert_eq!(request.count(NEWEST_INPUT), 0);
    }
}
