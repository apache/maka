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
const SUMMARY_PROMPT: &str = "cobalt-fixture-compaction-prompt";
const CHECKPOINT: &str = "cobalt-reusable-checkpoint";
const PREFIX_CALL: &str = "prefix-shell";
const SUFFIX_CALL: &str = "suffix-shell";
const LATER_INPUT: &str = "cobalt-later-input";
const LATER_ANSWER: &str = "Answer produced after the checkpoint's source cut.";
const SOURCE_IMAGE: &[u8] = include_bytes!("../../../../../assets/logo.png");

mod overflow_recovery;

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

async fn verify_cross_run_cut(sandbox: &Sandbox, session: &str, producer: &Value, adopter: &Value) {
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
    assert!(
        checkpoint.checkpoint.covered_through < adopted["admissionSequence"].as_u64().unwrap(),
        "{adopted}"
    );
    assert_eq!(
        checkpoint.summary_origin.unwrap().run.to_string(),
        producer.as_str().unwrap()
    );
}

#[derive(Clone, Copy)]
enum Scenario {
    WithinRun { image: bool },
    Steered,
    LaterRun,
    ToolRequested,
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
        let tools_opt = if matches!(scenario, Scenario::ToolRequested) {
            None
        } else {
            Some(["Shell"])
        };
        let created = call(&client, "agent", "create", json!({
            "title":"Background compaction","automaticTitle":false,"labels":[],"tools":tools_opt,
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

        let image = matches!(scenario, Scenario::WithinRun { image: true });
        let attachment_ids = if image {
            let payload: Arc<dyn ReadResource> = Arc::new(Image);
            let upload = call(
                &client,
                "agent",
                "uploadAttachment",
                json!({
                    "sessionId": session,
                    "name": "checkpoint-input.png",
                    "bytes": SOURCE_IMAGE.len(),
                    "digest": maka_agent_facts::artifact::content_digest(SOURCE_IMAGE),
                }),
                Attachments::from([("file".into(), payload)]),
            ).await;
            assert_eq!(upload["kind"], "uploaded", "{upload}");
            vec![upload["attachment"]["id"].clone()]
        } else {
            Vec::new()
        };
        let steered = matches!(scenario, Scenario::Steered);
        let input = if steered {
            format!("{COVERED_INPUT} {}", "中".repeat(32_000))
        } else {
            COVERED_INPUT.to_owned()
        };
        let sent = call(
            &client,
            "agent",
            "send",
            json!({
                "sessionId": session,
                "message": input,
                "attachments": attachment_ids,
                "delivery": "queue",
            }),
            Attachments::new(),
        ).await;
        assert!(matches!(sent["kind"].as_str(), Some("started" | "queued")), "{sent}");
        let mut target = json!({"kind":"message","messageId":sent["messageId"]});
        let first_main = if matches!(scenario, Scenario::ToolRequested) {
            let first = next_post(&mut requests, "first main step").await;
            first.handle.reply_tool_call(
                "discover-compact",
                "tool_search",
                json!({"query":"CompactContext","limit":1}),
            );
            let main = next_post(&mut requests, "CompactContext discovery").await;
            assert!(main.has_result("discover-compact", "CompactContext"), "{}", main.body);
            assert!(main.body["tools"].as_array().unwrap().iter().any(|tool| tool["function"]["name"] == "CompactContext"));
            main
        } else {
            next_post(&mut requests, "first main step").await
        };
        if image {
            first_main.assert_normalized_image();
        }
        if steered {
            first_main.shell(PREFIX_CALL, "printf pre-checkpoint-output", 25_000);
            let interrupted = next_post(&mut requests, "main before steering").await;
            assert!(!interrupted.contains(SUMMARY_PROMPT));
            let active = work(&client, session, target.clone(), None).await;
            let correction = call(&client, "agent", "send", json!({
                "sessionId":session, "expectedRunId":active["execution"]["runId"], "delivery":"steer",
                "message":format!("calibration-steer {}", "x".repeat(60_000))
            }), Attachments::new()).await;
            assert_eq!(correction["kind"], "queued", "{correction}");
            interrupted.handle.wait_closed().await;
        } else {
            first_main.shell(PREFIX_CALL, "printf pre-checkpoint-output", 44_000);
        }

        let a = next_post(&mut requests, "concurrent main and proactive summary (1)").await;
        let b = next_post(&mut requests, "concurrent main and proactive summary (2)").await;
        let (summary, main) = if a.contains(SUMMARY_PROMPT) { (a, b) } else { (b, a) };
        assert!(summary.contains(SUMMARY_PROMPT), "{}", summary.body);
        assert!(summary.has_result(PREFIX_CALL, "pre-checkpoint-output"), "{}", summary.body);
        if image {
            summary.assert_normalized_image();
        }
        assert!(main.has_result(PREFIX_CALL, "pre-checkpoint-output"), "{}", main.body);
        if steered {
            assert!(main.contains("calibration-steer"));
        }

        let history_tail = json!({"sessionId":session,"position":{"kind":"tail"},"view":"conversation"});
        let history = call(&client, "agent", "history", history_tail.clone(), Attachments::new()).await;
        assert_eq!(history["kind"], "ready", "{history}");
        let user = history["chunks"].as_array().unwrap().iter().find(|chunk| chunk["role"] == "user").unwrap().clone();

        let earlier_run = match scenario {
            Scenario::WithinRun { .. } | Scenario::Steered => {
                let effect = sandbox.workspace.join("compaction-effects.log");
                main.shell(
                    SUFFIX_CALL,
                    "printf 'during-summary\n' >> compaction-effects.log && printf post-checkpoint-output",
                    52_000,
                );
                tokio::time::timeout(Duration::from_secs(15), async {
                    loop {
                        let observed = call(&client, "agent", "observe", json!({"sessionId":session}), Attachments::new()).await;
                        if observed["compacting"].is_object() {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                }).await.expect("the hard threshold must expose a wait for the unfinished Summary");
                assert_eq!(tokio::fs::read_to_string(&effect).await.unwrap(), "during-summary\n");
                summary.finish(CHECKPOINT);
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
                    let sent = call(&client, "agent", "send", json!({
                        "sessionId":session,"message":format!("{LATER_INPUT} {}", "x".repeat(18_000)),"delivery":"queue",
                    }), Attachments::new()).await;
                    assert!(matches!(sent["kind"].as_str(), Some("started" | "queued")), "{sent}");
                    target = json!({"kind":"message","messageId":sent["messageId"]});
                    Some(completed["execution"]["runId"].clone())
                }
            }
        };

        let compacted = next_post(&mut requests, "checkpoint adoption").await;
        assert!(compacted.contains(CHECKPOINT), "{}", compacted.body);
        match scenario {
            Scenario::WithinRun { .. } | Scenario::Steered => {
                assert!(compacted.has_result(SUFFIX_CALL, "post-checkpoint-output"), "{}", compacted.body);
                assert!(!compacted.contains("pre-checkpoint-output"), "{}", compacted.body);
            }
            Scenario::ToolRequested => {
                assert!(compacted.has_result("manual-checkpoint", "requested"), "{}", compacted.body);
            }
            Scenario::LaterRun => {
                assert!(compacted.contains(LATER_INPUT), "{}", compacted.body);
                assert!(compacted.contains(LATER_ANSWER), "{}", compacted.body);
            }
        }
        compacted.finish("Done after adopting proactive checkpoint.");
        let finished = work(&client, session, target, Some("completed")).await;
        assert!(requests.try_recv().is_err(), "proactive compaction must not trigger any memory extraction");

        let history = call(&client, "agent", "history", history_tail, Attachments::new()).await;
        assert_eq!(history["kind"], "ready", "{history}");
        let compactions = history["chunks"].as_array().unwrap().iter()
            .filter(|chunk| chunk["role"] == "compaction").count();
        assert_eq!(compactions, 1, "{history}");
        host.quit(&mut client).await.unwrap();
        let run = &finished["execution"]["runId"];
        if let Some(earlier_run) = earlier_run {
            assert_ne!(run, &earlier_run);
            verify_cross_run_cut(&sandbox, session, &earlier_run, run).await;
            assert_successful_attempts(&sandbox, session, &earlier_run, 3).await;
            assert_successful_attempts(&sandbox, session, run, 1).await;
        } else if steered {
            let facts = identities(&sandbox, session, run).await;
            let outcomes: Vec<_> = facts.iter().filter(|fact| fact["kind"] == "model_closed")
                .map(|fact| fact["outcome"].as_str().unwrap()).collect();
            assert_eq!(outcomes, ["success", "aborted", "success", "success", "success"]);
        } else {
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
async fn steering_preserves_calibration_for_background_compaction() {
    exercise(Scenario::Steered).await;
}
