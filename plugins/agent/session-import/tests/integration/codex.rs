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

use futures_util::future::BoxFuture;
use maka_agent_facts::import::Content;
use maka_capabilities::filesystem::{OpenFile, ReadDirectory, ReadError, ReadRoot, database};
use maka_session_import::{Error, ExactMessage, ExactRecord, ExactSink, access::ReadSource, codex};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

async fn read(bytes: &[u8], id: &str) -> Result<maka_session_import::Transcript, Error> {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("rollout"), bytes).unwrap();
    let owner = maka_capabilities::call::Issuer::default()
        .issue(
            maka_capabilities::call::Identity::Remote {
                request_id: uuid::Uuid::new_v4(),
            },
            CancellationToken::new(),
        )
        .unwrap();
    let root = ReadRoot::open(directory.path()).await.unwrap();
    let file = root
        .bind_scope(&owner)
        .open_file(OpenFile::from("rollout".to_owned()))
        .await
        .unwrap();
    let result = codex::read(&file, id).await;
    file.close().await.unwrap();
    owner.finish().await.unwrap();
    result
}
fn lines(values: Vec<Value>) -> Vec<u8> {
    let mut result = Vec::new();
    for value in values {
        serde_json::to_writer(&mut result, &value).unwrap();
        result.push(b'\n');
    }
    result
}
fn meta() -> Value {
    json!({"type":"session_meta","payload":{"id":"source","cwd":"/source/workspace","model_provider":"not-a-model",
        "api_key":"not-conversation","provider_options":{"private":"never import"}}})
}
#[tokio::test]
async fn codex_keeps_observations_ordered_without_mirrors_or_invented_execution() {
    let user = "跨页正文".repeat(12_000);
    let mut bytes = lines(vec![
        meta(),
        json!({"type":"event_msg","payload":{"type":"agent_message","message":"leading assistant"}}),
        json!({"type":"turn_context","payload":{"turn_id":"first","model":"source-model"}}),
        json!({"type":"event_msg","timestamp":"2026-09-23T00:00:00Z","payload":{"type":"item_completed","item":{
            "type":"UserMessage","client_id":"client-message","content":[{"type":"text","text":user}]
        }}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":user}]}}),
        json!({"type":"event_msg","timestamp":"1790121600","payload":{"type":"item_completed","item":{
            "type":"Reasoning","id":"thinking","summary_text":["first thought",{"text":"second thought"}]
        }}}),
        json!({"type":"response_item","payload":{"type":"function_call","call_id":"foreign-call","namespace":"functions","name":"shell","arguments":"{\"command\":\"pwd\"}"}}),
        json!({"type":"event_msg","payload":{"type":"agent_message","message":"answer while tool runs"}}),
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"second"}}),
        json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"foreign-call","output":{"content":"a\nb\nc\n"}}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call","call_id":"foreign-call","name":"apply_patch","input":"*** patch ***"}}),
        json!({"type":"event_msg","payload":{"type":"user_message","images":["unavailable"]}}),
        json!({"type":"token_count","payload":{"api_key":"not-conversation"}}),
    ]);
    // A concurrent append may stop halfway through its final JSON value. Its
    // prefix is not presented as a complete message, nor confused with corruption.
    bytes.extend_from_slice(b"{\"type\":\"event_msg\",\"payload\":");
    let transcript = read(&bytes, "source").await.unwrap();
    assert_eq!(transcript.cwd.as_deref(), Some("/source/workspace"));
    assert_eq!(transcript.fingerprint.bytes, bytes.len() as u64);
    assert!(transcript.fingerprint.incomplete_tail);
    let records = &transcript.records;
    assert_eq!(records.len(), 8);
    assert_eq!(records[0].timestamp, None);
    assert!(
        matches!(&records[0].content, Content::Assistant { model: None, text, .. } if text == "leading assistant")
    );
    assert_eq!(records[1].source_message_id, "client-message");
    assert_eq!(records[1].source_turn_id, "first");
    assert_eq!(records[1].timestamp, Some(1_790_121_600_000));
    assert_eq!(records[1].timestamp, records[2].timestamp);
    assert!(matches!(&records[1].content, Content::User { text } if text == &user));
    assert!(
        matches!(&records[2].content, Content::Assistant { text, model, thinking }
        if text.is_empty() && model.as_deref() == Some("source-model") && thinking.as_deref() == Some("first thought\nsecond thought"))
    );
    let Content::ToolCall {
        call_id,
        name,
        input,
    } = &records[3].content
    else {
        panic!("missing call")
    };
    assert_eq!(name, "functions.shell");
    assert_eq!(input, &Some(json!({"command":"pwd"})));
    assert!(
        matches!(&records[4].content, Content::Assistant { text, .. } if text == "answer while tool runs")
    );
    assert!(
        matches!(&records[5].content, Content::ToolResult { call_id: key, output, .. }
        if key == call_id && output == &json!({"content":"a\nb\nc\n"}))
    );
    assert_eq!(
        records[5].source_turn_id, "first",
        "late result belongs to its call, not the next turn"
    );
    assert!(
        matches!(&records[6].content, Content::ToolCall { call_id: key, input, .. }
        if key != call_id && input == &Some(json!("*** patch ***")))
    );
    assert!(matches!(&records[7].content, Content::User { text } if text == "[Image]"));
    let encoded = serde_json::to_string(&transcript).unwrap();
    assert!(!encoded.contains("api_key") && !encoded.contains("provider_options"));
    let repeat = read(&bytes, "source").await.unwrap();
    assert_eq!(transcript.records, repeat.records);
    assert_eq!(transcript.fingerprint, repeat.fingerprint);

    let revised = lines(vec![
        meta(),
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"kept"}}),
        json!({"type":"event_msg","payload":{"type":"user_message","message":"keep","images":null}}),
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"withdrawn"}}),
        json!({"type":"event_msg","payload":{"type":"user_message","message":"withdrawn"}}),
        json!({"type":"response_item","payload":{"type":"function_call","call_id":"reuse","name":"shell","arguments":"{}"}}),
        json!({"type":"event_msg","payload":{"type":"thread_rolled_back","num_turns":1}}),
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"replacement"}}),
        json!({"type":"event_msg","payload":{"type":"user_message","message":"replacement"}}),
        json!({"type":"response_item","payload":{"type":"function_call","call_id":"reuse","name":"shell","arguments":"{}"}}),
        json!({"type":"event_msg","payload":{"type":"item_completed","item":{"type":"Plan","id":"plan","text":"actual plan"}}}),
        json!({"type":"event_msg","payload":{"type":"item_completed","item":{"type":"Reasoning","id":"raw","summary_text":[],"raw_content":["actual thought"]}}}),
        json!({"type":"event_msg","payload":{"type":"agent_reasoning_raw_content","text":"legacy thought"}}),
        json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"reuse","output":"observed"}}),
    ]);
    let revised = read(&revised, "source").await.unwrap();
    assert_eq!(revised.records.len(), 7);
    assert!(
        !serde_json::to_string(&revised)
            .unwrap()
            .contains("withdrawn")
    );
    assert!(
        matches!(&revised.records[3].content, Content::Assistant { text, .. } if text == "actual plan")
    );
    assert!(
        matches!(&revised.records[4].content, Content::Assistant { thinking, .. } if thinking.as_deref() == Some("actual thought"))
    );
    assert!(
        matches!(&revised.records[5].content, Content::Assistant { thinking, .. } if thinking.as_deref() == Some("legacy thought"))
    );
    let Content::ToolCall { call_id, .. } = &revised.records[2].content else {
        panic!("missing replacement call")
    };
    assert!(
        matches!(&revised.records[6].content, Content::ToolResult { call_id: key, .. } if key == call_id)
    );
}

#[tokio::test]
async fn codex_rejects_corruption_and_identity_mismatch_but_keeps_large_history() {
    let valid = lines(vec![
        meta(),
        json!({"type":"event_msg","payload":{"type":"user_message","message":"hello"}}),
    ]);
    assert!(matches!(
        read(&valid, "another-session").await,
        Err(Error::Invalid(_))
    ));
    let mut corrupted = valid.clone();
    corrupted.extend_from_slice(b"{broken}\n");
    assert!(matches!(
        read(&corrupted, "source").await,
        Err(Error::Decode { line: 3, .. })
    ));
    corrupted.pop(); // A syntax error is still corruption without a newline.
    assert!(matches!(
        read(&corrupted, "source").await,
        Err(Error::Decode { line: 3, .. })
    ));
    let only_tools = lines(vec![
        meta(),
        json!({"type":"response_item","payload":{
            "type":"function_call","call_id":"call","name":"shell","arguments":"{}"
        }}),
    ]);
    assert!(matches!(
        read(&only_tools, "source").await,
        Err(Error::Invalid(_))
    ));
    let oversized = lines(vec![
        meta(),
        json!({"type":"event_msg","payload":{
            "type":"user_message","message":"x".repeat(6 * 1024 * 1024)
        }}),
    ]);
    let imported = read(&oversized, "source").await.unwrap();
    assert!(
        matches!(&imported.records[0].content, Content::User { text } if text.len() == 6 * 1024 * 1024)
    );
    let mut unterminated = valid.clone();
    unterminated.pop();
    assert!(
        !read(&unterminated, "source")
            .await
            .unwrap()
            .fingerprint
            .incomplete_tail
    );
    let malformed_known = lines(vec![
        meta(),
        json!({"type":"event_msg","payload":{"type":"agent_message","message":42}}),
    ]);
    assert!(matches!(
        read(&malformed_known, "source").await,
        Err(Error::Decode { line: 2, .. })
    ));
    let dense = vec![0; 65_536];
    let dense_output = lines(vec![
        meta(),
        json!({"type":"event_msg","payload":{"type":"user_message","message":"Keep dense tool history"}}),
        json!({"type":"response_item","payload":{
            "type":"function_call_output","call_id":"dense","output":dense
        }}),
    ]);
    assert!(read(&dense_output, "source").await.is_ok());
    // Large tool arguments and output remain intact historical evidence.
    let dense_input = lines(vec![
        meta(),
        json!({"type":"event_msg","payload":{"type":"user_message","message":"Keep dense tool history"}}),
        json!({"type":"response_item","payload":{
            "type":"function_call","call_id":"dense","name":"shell","arguments":serde_json::to_string(&dense).unwrap()
        }}),
    ]);
    assert!(read(&dense_input, "source").await.is_ok());
}

#[tokio::test]
async fn codex_omits_only_complete_maka_instruction_messages() {
    let instructions = "<maka_system_instructions>\nCaptured guidance\n</maka_system_instructions>";
    let request = "Explain <maka_system_instructions> without treating it as setup.";
    let quoted = format!("{instructions}\nPlease explain this wrapper.");
    let bytes = lines(vec![
        meta(),
        json!({"type":"event_msg","payload":{"type":"user_message","message":instructions}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":instructions}]}}),
        json!({"type":"event_msg","payload":{"type":"item_completed","item":{"type":"UserMessage","content":[{"type":"text","text":instructions}]}}}),
        json!({"type":"event_msg","payload":{"type":"user_message","message":request}}),
        json!({"type":"response_item","payload":{"type":"function_call","call_id":"native","name":"shell","arguments":"{\"command\":\"pwd\"}"}}),
        json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"native","output":"/source/workspace"}}),
        json!({"type":"event_msg","payload":{"type":"agent_message","message":"Real answer"}}),
        json!({"type":"event_msg","payload":{"type":"user_message","message":quoted}}),
    ]);
    let transcript = read(&bytes, "source").await.unwrap();
    assert_eq!(transcript.title, request);
    let conversation: Vec<_> = transcript
        .records
        .iter()
        .filter_map(|record| match &record.content {
            Content::User { text } | Content::Assistant { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(conversation, [request, "Real answer", quoted.as_str()]);
    assert_eq!(transcript.records.len(), 5);
    assert!(
        matches!(&transcript.records[1].content, Content::ToolCall { name, .. } if name == "shell")
    );
    assert!(
        matches!(&transcript.records[2].content, Content::ToolResult { output, .. } if output == "/source/workspace")
    );
}

struct NoopSource;
impl ReadSource for NoopSource {
    fn open_file(
        &self,
        _path: String,
    ) -> BoxFuture<'_, Result<maka_capabilities::filesystem::PinnedFile, Error>> {
        Box::pin(async { Err(Error::Invalid("unexpected file read")) })
    }
    fn directory(&self, _path: String) -> BoxFuture<'_, Result<ReadDirectory, Error>> {
        Box::pin(async { Err(Error::Invalid("unexpected directory read")) })
    }
    fn query_database(
        &self,
        _input: database::Read,
    ) -> BoxFuture<'_, Result<Vec<database::Table>, database::Error>> {
        Box::pin(async { Err(database::Error::Denied) })
    }
}

#[derive(Default)]
struct CollectSink {
    raw_records: usize,
    messages: Vec<ExactMessage>,
}
impl ExactSink for CollectSink {
    fn record(&mut self, record: ExactRecord) -> BoxFuture<'_, Result<(), Error>> {
        self.raw_records += 1;
        self.messages.extend(record.messages);
        Box::pin(async { Ok(()) })
    }
}

async fn read_exact(
    bytes: &[u8],
    id: &str,
) -> Result<(maka_session_import::ExactTranscript, CollectSink), Error> {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("rollout.jsonl.zst"), bytes).unwrap();
    let owner = maka_capabilities::call::Issuer::default()
        .issue(
            maka_capabilities::call::Identity::Remote {
                request_id: uuid::Uuid::new_v4(),
            },
            CancellationToken::new(),
        )
        .unwrap();
    let root = ReadRoot::open(directory.path()).await.unwrap();
    let file = root
        .bind_scope(&owner)
        .open_file(OpenFile::from("rollout.jsonl.zst".to_owned()))
        .await
        .unwrap();
    let mut sink = CollectSink::default();
    let result = codex::read_exact(&NoopSource, &file, id, &mut sink).await;
    file.close().await.unwrap();
    owner.finish().await.unwrap();
    result.map(|transcript| (transcript, sink))
}

#[tokio::test]
async fn codex_titles_a_chat_with_what_the_user_typed() {
    let message = |role: &str, text: &str| json!({"type":"response_item","payload":{"type":"message","role":role,"content":[{"type":"input_text","text":text}]}});
    // The prompt of another chat, the instructions of Codex and Maka and the environment come
    // before the first question.
    let added = [
        json!({"type":"response_item","payload":{"type":"function_call_output","id":"fco_1","name":"create_thread","output":"Review the patch"}}),
        message("developer", "<permissions instructions>\nRead-only"),
        message(
            "user",
            "# AGENTS.md instructions for /work\n\n<INSTRUCTIONS>\nBe brief\n</INSTRUCTIONS>",
        ),
        message(
            "user",
            "<environment_context>\n  <shell>bash</shell>\n</environment_context>",
        ),
        message(
            "user",
            "<maka_system_instructions>\nBe brief\n</maka_system_instructions>",
        ),
    ];
    let question = "Look for a match";
    let events = [
        json!({"type":"event_msg","payload":{"type":"user_message","message":question}}),
        json!({"type":"event_msg","payload":{"type":"item_completed","item":{"type":"UserMessage","content":[{"type":"text","text":question}]}}}),
    ];
    for event in events {
        let mut rows = vec![meta()];
        rows.extend(added.clone());
        rows.extend([message("user", "What the model gets"), event]);
        let raw = lines(rows);
        let (exact, sink) = read_exact(&raw, "source").await.unwrap();
        assert_eq!(exact.title, question);
        assert_eq!(sink.messages.len(), 6, "everything stays in the chat");
        assert_eq!(read(&raw, "source").await.unwrap().title, question);
    }

    // Without its event the question itself has to do, even if a later turn has an event.
    for question in [question, "# AGENTS.md instructions are missing here"] {
        let mut rows = vec![meta()];
        rows.extend(added.clone());
        rows.push(message("user", question));
        let raw = lines(rows.clone());
        assert_eq!(read_exact(&raw, "source").await.unwrap().0.title, question);
        rows.extend([
            json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Found"}]}}),
            message("user", "Explain the second line"),
            json!({"type":"event_msg","payload":{"type":"user_message","message":"Explain the second line"}}),
        ]);
        let raw = lines(rows);
        assert_eq!(read_exact(&raw, "source").await.unwrap().0.title, question);
    }
}

#[tokio::test]
async fn codex_reads_zstd_rollouts_and_skips_modern_non_conversation_response_items() {
    let part1 = lines(vec![
        meta(),
        json!({"type":"turn_context","payload":{"turn_id":"t1","model":"gpt-5"}}),
        json!({"type":"response_item","payload":{"type":"additional_tools","id":"at_1","role":"developer","tools":[]}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Check web search and tools"}]}}),
        json!({"type":"response_item","payload":{"type":"web_search_call","status":"completed","action":{"type":"search","query":"rust zstd"}}}),
        json!({"type":"response_item","payload":{"type":"tool_search_call","call_id":"ts_1","status":"completed","arguments":{"query":"fs"}}}),
        json!({"type":"response_item","payload":{"type":"tool_search_output","call_id":"ts_1","status":"completed","tools":[]}}),
    ]);
    let part2 = lines(vec![
        json!({"type":"response_item","payload":{"type":"image_generation_call","id":"ig_1","status":"completed","result":""}}),
        json!({"type":"response_item","payload":{"type":"agent_message","id":"am_1","author":"/root/worker","recipient":"/root","content":[]}}),
        json!({"type":"response_item","payload":{"type":"ghost_snapshot","ghost_commit":{}}}),
        json!({"type":"response_item","payload":{"type":"compaction","encrypted_content":"abc"}}),
        json!({"type":"response_item","payload":{"type":"compaction_summary","summary":"compact"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"All done."}]}}),
    ]);
    // Concatenate two independent zstd frames to verify multi-frame streaming decompression.
    let mut compressed = zstd::bulk::compress(&part1, 3).unwrap();
    compressed.extend_from_slice(&zstd::bulk::compress(&part2, 3).unwrap());

    let (exact, sink) = read_exact(&compressed, "source").await.unwrap();
    assert_eq!(exact.title, "Check web search and tools");
    assert_eq!(exact.fingerprint.bytes, compressed.len() as u64);
    assert!(!exact.fingerprint.incomplete_tail);
    assert_eq!(sink.raw_records, 13);
    assert_eq!(sink.messages.len(), 2);

    // Legacy reader also transparently reads `.jsonl.zst` multi-frame rollouts.
    let legacy_p1 = lines(vec![
        meta(),
        json!({"type":"event_msg","payload":{"type":"user_message","message":"Hello compressed"}}),
    ]);
    let legacy_p2 = lines(vec![
        json!({"type":"event_msg","payload":{"type":"agent_message","message":"World"}}),
    ]);
    let mut legacy_zst = zstd::bulk::compress(&legacy_p1, 3).unwrap();
    legacy_zst.extend_from_slice(&zstd::bulk::compress(&legacy_p2, 3).unwrap());
    let legacy = read(&legacy_zst, "source").await.unwrap();
    assert_eq!(legacy.title, "Hello compressed");
    assert_eq!(legacy.fingerprint.bytes, legacy_zst.len() as u64);
    assert_eq!(legacy.records.len(), 2);

    // Multi-page (> 64 KiB compressed) zstd rollout verifies raw-byte SHA-256 fingerprint across pages.
    let mut large_payload = lines(vec![meta()]);
    let mut seed = 0x1234_5678_9abc_def0u64;
    let mut pseudo_random = String::with_capacity(140 * 1024);
    for _ in 0..(140 * 1024) {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let ch = b'!' + ((seed >> 56) as u8 % 93);
        let ch = if ch == b'"' || ch == b'\\' { b'x' } else { ch };
        pseudo_random.push(ch as char);
    }
    large_payload.extend_from_slice(&lines(vec![
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":pseudo_random}]}}),
    ]));
    let large_zst = zstd::bulk::compress(&large_payload, 1).unwrap();
    assert!(
        large_zst.len() > 64 * 1024,
        "test fixture must exceed 64 KiB compressed page boundary"
    );
    let (large_exact, _) = read_exact(&large_zst, "source").await.unwrap();
    assert_eq!(large_exact.fingerprint.bytes, large_zst.len() as u64);
    assert_eq!(
        large_exact.fingerprint.sha256,
        hex::encode(Sha256::digest(&large_zst))
    );

    // Corrupt, truncated, and trailing-garbage zstd streams must all be rejected strictly.
    let mut corrupt = legacy_zst.clone();
    let last = corrupt.len() - 1;
    corrupt[last] ^= 0xff;
    assert!(matches!(
        read_exact(&corrupt, "source").await,
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        read(&corrupt, "source").await,
        Err(Error::Invalid(_))
    ));
    let truncated = &legacy_zst[..legacy_zst.len() - 4];
    assert!(matches!(
        read_exact(truncated, "source").await,
        Err(Error::Invalid(_))
    ));
    let mut trailing = legacy_zst.clone();
    trailing.push(0x42);
    assert!(matches!(
        read_exact(&trailing, "source").await,
        Err(Error::Invalid(_))
    ));

    // Tiny zstd decompression bomb (> 16 MiB at > 128x ratio) must be rejected cleanly.
    let bomb_plain = vec![b' '; 18 * 1024 * 1024];
    let bomb_zst = zstd::bulk::compress(&bomb_plain, 3).unwrap();
    assert!(bomb_zst.len() < 16 * 1024);
    assert!(matches!(
        read_exact(&bomb_zst, "source").await,
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        read(&bomb_zst, "source").await,
        Err(Error::Invalid(_))
    ));

    // Cancellation during zstd streaming propagates ReadError::Retired.
    {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("rollout.jsonl.zst"), &large_zst).unwrap();
        let cancel = CancellationToken::new();
        let scope = maka_capabilities::call::Issuer::default()
            .issue(
                maka_capabilities::call::Identity::Remote {
                    request_id: uuid::Uuid::new_v4(),
                },
                cancel.clone(),
            )
            .unwrap();
        let root = ReadRoot::open(dir.path()).await.unwrap();
        let file = root
            .bind_scope(&scope)
            .open_file(OpenFile::from("rollout.jsonl.zst".to_owned()))
            .await
            .unwrap();
        cancel.cancel();
        let mut sink = CollectSink::default();
        assert!(matches!(
            codex::read_exact(&NoopSource, &file, "source", &mut sink).await,
            Err(Error::Read(ReadError::Retired))
        ));
        assert!(matches!(
            codex::read(&file, "source").await,
            Err(Error::Read(ReadError::Retired))
        ));
        file.close().await.unwrap();
        scope.finish().await.unwrap();
    }

    // Unknown future `response_item` kinds must still fail closed with Error::Unsupported.
    let unknown = lines(vec![
        meta(),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Hi"}]}}),
        json!({"type":"response_item","payload":{"type":"future_unknown_item"}}),
    ]);
    assert!(matches!(
        read_exact(&unknown, "source").await,
        Err(Error::Unsupported(_))
    ));

    let img_a = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    // Priority-2 response_item inline data URI covers priority-1 local_image path mirror.
    let pasted = lines(vec![
        meta(),
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"t1"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[
            {"type":"input_text","text":"See screenshot"},
            {"type":"input_image","image_url":img_a}
        ]}}),
        json!({"type":"event_msg","payload":{"type":"item_completed","turn_id":"t1","item":{
            "type":"UserMessage","content":[
                {"type":"text","text":"See screenshot"},
                {"type":"local_image","path":"C:\\Users\\Alice\\AppData\\Local\\Temp\\codex-clipboard-1.png"}
            ]
        }}}),
    ]);
    let (_, pasted_sink) = read_exact(&pasted, "source").await.unwrap();
    assert_eq!(pasted_sink.messages.len(), 2);

    // Migrated turn-boundary shift: inline image selected in active turn t1 covers mirror in t2.
    let shifted = lines(vec![
        meta(),
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"t1"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[
            {"type":"input_text","text":"Turn 2 prompt"},
            {"type":"input_image","image_url":img_a}
        ]}}),
        json!({"type":"event_msg","payload":{"type":"task_complete","turn_id":"t1"}}),
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"t2"}}),
        json!({"type":"event_msg","payload":{"type":"item_completed","turn_id":"t2","item":{
            "type":"UserMessage","content":[
                {"type":"text","text":"Turn 2 prompt"},
                {"type":"image","image_url":img_a}
            ]
        }}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[
            {"type":"input_text","text":"Turn 3 prompt"}
        ]}}),
    ]);
    assert!(read_exact(&shifted, "source").await.is_ok());

    // Lossy drop must still fail closed when priority-2 lacks inline coverage for local_image.
    let dropped_local = lines(vec![
        meta(),
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"t1"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[
            {"type":"input_text","text":"No image here"}
        ]}}),
        json!({"type":"event_msg","payload":{"type":"item_completed","turn_id":"t1","item":{
            "type":"UserMessage","content":[
                {"type":"text","text":"No image here"},
                {"type":"local_image","path":"C:\\Users\\Alice\\Temp\\lost.png"}
            ]
        }}}),
    ]);
    assert!(matches!(
        read_exact(&dropped_local, "source").await,
        Err(Error::Unsupported(_))
    ));

    // Inline image paired with an inline mirror cannot also be double-counted for an extra local_image.
    let double_count = lines(vec![
        meta(),
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"t1"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[
            {"type":"input_text","text":"Only one image kept"},
            {"type":"input_image","image_url":img_a}
        ]}}),
        json!({"type":"event_msg","payload":{"type":"item_completed","turn_id":"t1","item":{
            "type":"UserMessage","content":[
                {"type":"text","text":"Two images in mirror"},
                {"type":"image","image_url":img_a},
                {"type":"local_image","path":"C:\\Users\\Alice\\Temp\\dropped-second.png"}
            ]
        }}}),
    ]);
    assert!(matches!(
        read_exact(&double_count, "source").await,
        Err(Error::Unsupported(_))
    ));

    // P0 inline + P1 local_image + P2 inline in the same turn must pass (per-layer validation).
    let three_layer = lines(vec![
        meta(),
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"t1"}}),
        json!({"type":"event_msg","payload":{"type":"user_message","message":"Look","images":[img_a]}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[
            {"type":"input_text","text":"Look"},
            {"type":"input_image","image_url":img_a}
        ]}}),
        json!({"type":"event_msg","payload":{"type":"item_completed","turn_id":"t1","item":{
            "type":"UserMessage","content":[
                {"type":"text","text":"Look"},
                {"type":"local_image","path":"C:\\Users\\Alice\\Temp\\clip.png"}
            ]
        }}}),
    ]);
    assert!(read_exact(&three_layer, "source").await.is_ok());

    // Duplicate identical pasted images in one turn preserve multiplicity (2 inline cover 2 local paths).
    let dup_pasted = lines(vec![
        meta(),
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"t1"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[
            {"type":"input_text","text":"Two identical pastes"},
            {"type":"input_image","image_url":img_a},
            {"type":"input_image","image_url":img_a}
        ]}}),
        json!({"type":"event_msg","payload":{"type":"item_completed","turn_id":"t1","item":{
            "type":"UserMessage","content":[
                {"type":"text","text":"Two identical pastes"},
                {"type":"local_image","path":"C:\\Users\\Alice\\Temp\\clip-1.png"},
                {"type":"local_image","path":"C:\\Users\\Alice\\Temp\\clip-2.png"}
            ]
        }}}),
    ]);
    assert!(read_exact(&dup_pasted, "source").await.is_ok());

    // Non-image attachments (file, audio) and remote URLs must NEVER be masked by an inline image.
    for dropped_block in [
        json!({"type":"file","path":"/work/spec.pdf"}),
        json!({"type":"audio","path":"/work/clip.wav"}),
        json!({"type":"image","image_url":"https://example.com/remote.png"}),
    ] {
        let dropped = lines(vec![
            meta(),
            json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"t1"}}),
            json!({"type":"response_item","payload":{"type":"message","role":"user","content":[
                {"type":"input_text","text":"Has image"},
                {"type":"input_image","image_url":img_a}
            ]}}),
            json!({"type":"event_msg","payload":{"type":"item_completed","turn_id":"t1","item":{
                "type":"UserMessage","content":[
                    {"type":"text","text":"Has dropped non-local-image"},
                    dropped_block
                ]
            }}}),
        ]);
        assert!(matches!(
            read_exact(&dropped, "source").await,
            Err(Error::Unsupported(_))
        ));
    }

    // Cross-category leak: system/developer inline image cannot cover a dropped user mirror image.
    let cross_category = lines(vec![
        meta(),
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"t1"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"developer","content":[
            {"type":"input_image","image_url":img_a}
        ]}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[
            {"type":"input_text","text":"User dropped image"}
        ]}}),
        json!({"type":"event_msg","payload":{"type":"item_completed","turn_id":"t1","item":{
            "type":"UserMessage","content":[
                {"type":"text","text":"User dropped image"},
                {"type":"image","image_url":img_a}
            ]
        }}}),
    ]);
    assert!(matches!(
        read_exact(&cross_category, "source").await,
        Err(Error::Unsupported(_))
    ));

    // Already-paired image in t1 cannot also mask a dropped mirror image in t2.
    let reuse_paired = lines(vec![
        meta(),
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"t1"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[
            {"type":"input_text","text":"Turn 1"},
            {"type":"input_image","image_url":img_a}
        ]}}),
        json!({"type":"event_msg","payload":{"type":"item_completed","turn_id":"t1","item":{
            "type":"UserMessage","content":[
                {"type":"text","text":"Turn 1"},
                {"type":"image","image_url":img_a}
            ]
        }}}),
        json!({"type":"event_msg","payload":{"type":"task_complete","turn_id":"t1"}}),
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"t2"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[
            {"type":"input_text","text":"Turn 2 dropped"}
        ]}}),
        json!({"type":"event_msg","payload":{"type":"item_completed","turn_id":"t2","item":{
            "type":"UserMessage","content":[
                {"type":"text","text":"Turn 2 dropped"},
                {"type":"image","image_url":img_a}
            ]
        }}}),
    ]);
    assert!(matches!(
        read_exact(&reuse_paired, "source").await,
        Err(Error::Unsupported(_))
    ));

    // Cross-turn double counting: t1's inline image used for t1's local_image cannot also cover t2's inline mirror.
    let cross_turn_double = lines(vec![
        meta(),
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"t1"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[
            {"type":"input_text","text":"Turn 1"},
            {"type":"input_image","image_url":img_a}
        ]}}),
        json!({"type":"event_msg","payload":{"type":"item_completed","turn_id":"t1","item":{
            "type":"UserMessage","content":[
                {"type":"text","text":"Turn 1"},
                {"type":"local_image","path":"C:\\Users\\Alice\\Temp\\clip-1.png"}
            ]
        }}}),
        json!({"type":"event_msg","payload":{"type":"task_complete","turn_id":"t1"}}),
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"t2"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[
            {"type":"input_text","text":"Turn 2 dropped"}
        ]}}),
        json!({"type":"event_msg","payload":{"type":"item_completed","turn_id":"t2","item":{
            "type":"UserMessage","content":[
                {"type":"text","text":"Turn 2 dropped"},
                {"type":"image","image_url":img_a}
            ]
        }}}),
    ]);
    assert!(matches!(
        read_exact(&cross_turn_double, "source").await,
        Err(Error::Unsupported(_))
    ));
}

#[tokio::test]
async fn codex_keeps_the_sounds_of_users_and_tools() {
    use maka_session_import::{ExactContent, ExactPart, MediaBody};
    let asked = "data:audio/wav;base64,YXNrZWQ=";
    let answered = "data:audio/wav;base64,YW5zd2VyZWQ=";
    let raw = lines(vec![
        meta(),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[
            {"type":"input_text","text":"Say this"},
            {"type":"input_audio","audio_url":asked}
        ]}}),
        json!({"type":"event_msg","payload":{"type":"item_completed","item":{"type":"UserMessage","content":[
            {"type":"text","text":"Say this"},
            {"type":"audio","audio_url":asked}
        ]}}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call","call_id":"c1","name":"exec","input":"audio(clip)"}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"c1","output":[
            {"type":"input_text","text":"Spoken"},
            {"type":"input_audio","audio_url":answered}
        ]}}),
    ]);
    let (_, sink) = read_exact(&raw, "source").await.unwrap();
    let mut sounds = Vec::new();
    for part in sink.messages.into_iter().flat_map(|message| message.parts) {
        match part {
            ExactPart::Input { media, .. } => sounds.extend(media),
            ExactPart::ToolReturn { projection, .. } => {
                sounds.extend(projection.into_iter().filter_map(|content| match content {
                    ExactContent::Media(media) => Some(media),
                    ExactContent::Text(_) => None,
                }));
            }
            ExactPart::Model { .. } => {}
        }
    }
    let heard: Vec<_> = sounds
        .iter()
        .map(|sound| match &sound.body {
            MediaBody::Inline(bytes) => (sound.mime_type.as_str(), bytes.as_slice()),
            _ => panic!("the sound is stored in the chat itself"),
        })
        .collect();
    assert_eq!(
        heard,
        [
            ("audio/wav", &b"asked"[..]),
            ("audio/wav", &b"answered"[..])
        ]
    );
}

/// Codex stores the bytes of a local file in the full message, and only its path in the events.
#[tokio::test]
async fn codex_pairs_local_sounds_with_their_bytes() {
    use maka_session_import::{ExactPart, MediaBody};
    let sound = json!({"type":"input_audio","audio_url":"data:audio/wav;base64,YXNrZWQ="});
    let picture = json!({"type":"input_image","image_url":"data:image/png;base64,YXNrZWQ="});
    let missing = "/no/such/folder/asked.wav";
    let event = json!({"type":"user_message","message":"Listen","local_audio":[missing]});
    let item = json!({"type":"item_completed","item":{"type":"UserMessage","content":[
        {"type":"text","text":"Listen"},
        {"type":"local_audio","path":missing}
    ]}});
    let chat = |media: &[&Value], mirror: &Value| {
        let mut content = vec![json!({"type":"input_text","text":"Listen"})];
        content.extend(media.iter().copied().cloned());
        lines(vec![
            meta(),
            json!({"type":"response_item","payload":{"type":"message","role":"user","content":content}}),
            json!({"type":"event_msg","payload":mirror}),
        ])
    };
    for mirror in [&event, &item] {
        let (_, sink) = read_exact(&chat(&[&sound], mirror), "source")
            .await
            .unwrap();
        let sounds: Vec<_> = sink
            .messages
            .into_iter()
            .flat_map(|message| message.parts)
            .filter_map(|part| match part {
                ExactPart::Input { media, .. } => Some(media),
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!(sounds.len(), 1);
        assert!(matches!(&sounds[0].body, MediaBody::Inline(bytes) if bytes == b"asked"));

        // a picture can't stand in for the sound
        for media in [&[][..], &[&picture][..]] {
            let error = read_exact(&chat(media, mirror), "source")
                .await
                .err()
                .unwrap();
            assert!(
                error
                    .to_string()
                    .contains("absent from the selected full record")
            );
        }
    }
    let two =
        json!({"type":"user_message","message":"Listen","local_audio":[missing, "/other.wav"]});
    assert!(read_exact(&chat(&[&sound], &two), "source").await.is_err());
    assert!(
        read_exact(&chat(&[&sound, &sound], &two), "source")
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn codex_reads_delegated_thread_call_outputs_and_skips_configuration_update() {
    let raw = lines(vec![
        meta(),
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"t1"}}),
        json!({"type":"turn_context","payload":{"turn_id":"t1","model":"gpt-6"}}),
        json!({"type":"response_item","payload":{
            "type":"function_call_output",
            "id":"fco_1",
            "name":"create_thread",
            "namespace":"codex_app",
            "output":"<codex_delegation>\n  <input>Review UTF-8 BOM patch</input>\n</codex_delegation>"
        }}),
        json!({"type":"response_item","payload":{"type":"configuration_update","reasoning":{"effort":"xhigh"}}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call","call_id":"call_1","name":"exec","input":"git diff"}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"call_1","output":"ok"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Looks good."}]}}),
        json!({"type":"event_msg","payload":{"type":"item_completed","turn_id":"t1","item":{"type":"AgentMessage","id":"msg_1","content":[{"type":"Text","text":"Looks good."}]}}}),
        json!({"type":"event_msg","payload":{"type":"task_complete","turn_id":"t1"}}),
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"t2"}}),
        json!({"type":"turn_context","payload":{"turn_id":"t2","model":"gpt-6"}}),
        json!({"type":"response_item","payload":{
            "type":"function_call_output",
            "id":"fco_2",
            "name":"send_message_to_thread",
            "namespace":"codex_app",
            "output":[{"type":"output_text","text":"Follow-up check"}]
        }}),
        json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Confirmed."}]}}),
        json!({"type":"event_msg","payload":{"type":"item_completed","turn_id":"t2","item":{"type":"AgentMessage","id":"msg_2","content":[{"type":"Text","text":"Confirmed."}]}}}),
    ]);

    let (exact, sink) = read_exact(&raw, "source").await.unwrap();
    assert_eq!(sink.raw_records, 15);
    assert_eq!(
        sink.messages.iter().map(|m| m.role).collect::<Vec<_>>(),
        vec![
            maka_agent_facts::history_snapshot::HistoricalRole::Context,
            maka_agent_facts::history_snapshot::HistoricalRole::Assistant,
            maka_agent_facts::history_snapshot::HistoricalRole::Tool,
            maka_agent_facts::history_snapshot::HistoricalRole::Assistant,
            maka_agent_facts::history_snapshot::HistoricalRole::Context,
            maka_agent_facts::history_snapshot::HistoricalRole::Assistant,
        ]
    );
    assert!(exact.title.contains("codex_delegation"));

    // Legacy reader also accepts delegated `function_call_output` without `call_id`.
    let legacy = read(&raw, "source").await.unwrap();
    assert!(legacy.records.iter().any(|record| matches!(
        &record.content,
        Content::Note { text } if text.contains("Review UTF-8 BOM patch")
    )));
    assert!(legacy.records.iter().any(|record| matches!(
        &record.content,
        Content::Note { text } if text == "Follow-up check"
    )));

    // Without explicit `turn_id` events, consecutive delegated prompts split into distinct derived turns.
    let implicit_turns = lines(vec![
        meta(),
        json!({"type":"response_item","payload":{
            "type":"function_call_output",
            "id":"fco_1",
            "name":"create_thread",
            "namespace":"codex_app",
            "output":"First delegated prompt"
        }}),
        json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"First reply"}]}}),
        json!({"type":"response_item","payload":{
            "type":"function_call_output",
            "id":"fco_2",
            "name":"send_message_to_thread",
            "namespace":"codex_app",
            "output":"Second delegated prompt"
        }}),
        json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Second reply"}]}}),
    ]);
    let (_, implicit_sink) = read_exact(&implicit_turns, "source").await.unwrap();
    assert_eq!(implicit_sink.messages.len(), 4);
    assert_eq!(
        implicit_sink.messages[0].turn_ordinal,
        implicit_sink.messages[1].turn_ordinal
    );
    assert_ne!(
        implicit_sink.messages[0].turn_ordinal,
        implicit_sink.messages[2].turn_ordinal
    );
    assert_eq!(
        implicit_sink.messages[2].turn_ordinal,
        implicit_sink.messages[3].turn_ordinal
    );

    // Malformed `function_call_output` without `call_id` or `name` still fails closed.
    let malformed = lines(vec![
        meta(),
        json!({"type":"response_item","payload":{"type":"function_call_output","id":"fco_bad","output":"orphan"}}),
    ]);
    assert!(matches!(
        read_exact(&malformed, "source").await,
        Err(Error::Unsupported(_))
    ));
    assert!(matches!(
        read(&malformed, "source").await,
        Err(Error::Invalid(_))
    ));

    // `custom_tool_call_output` missing `call_id` always fails closed even with `id` + `name`.
    let malformed_custom = lines(vec![
        meta(),
        json!({"type":"response_item","payload":{"type":"custom_tool_call_output","id":"cto_1","name":"exec","output":"orphan"}}),
    ]);
    assert!(matches!(
        read_exact(&malformed_custom, "source").await,
        Err(Error::Unsupported(_))
    ));
    assert!(matches!(
        read(&malformed_custom, "source").await,
        Err(Error::Decode { .. })
    ));

    // Delegated `function_call_output` with null output or unknown block type fails closed.
    let null_output = lines(vec![
        meta(),
        json!({"type":"response_item","payload":{"type":"function_call_output","id":"fco_null","name":"create_thread","output":null}}),
    ]);
    assert!(matches!(
        read_exact(&null_output, "source").await,
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        read(&null_output, "source").await,
        Err(Error::Invalid(_))
    ));

    let unknown_block = lines(vec![
        meta(),
        json!({"type":"response_item","payload":{"type":"function_call_output","id":"fco_blk","name":"create_thread","output":[{"type":"mystery_block"}]}}),
    ]);
    assert!(matches!(
        read_exact(&unknown_block, "source").await,
        Err(Error::Unsupported(_))
    ));

    // A normal `function_call_output` with a `call_id` that has no matching call still fails closed.
    let unmatched = lines(vec![
        meta(),
        json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"call_missing","name":"create_thread","output":"orphan"}}),
    ]);
    assert!(matches!(
        read_exact(&unmatched, "source").await,
        Err(Error::Unsupported(_))
    ));
}

#[tokio::test]
async fn codex_handles_encrypted_content_blocks_and_fails_closed_on_malformed() {
    use maka_session_import::ExactPart;

    let valid = lines(vec![
        meta(),
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"t1"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Check memory"}]}}),
        json!({"type":"response_item","payload":{"type":"function_call","call_id":"call_1","name":"exec","arguments":"{}"}}),
        json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"call_1","output":[
            {"type":"input_text","text":"ok"},
            {"type":"encrypted_content","encrypted_content":"enc-tool-payload"}
        ]}}),
        json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[
            {"type":"output_text","text":"Done."},
            {"type":"encrypted_content","encrypted_content":"enc-asst-payload"}
        ]}}),
        json!({"type":"response_item","payload":{"type":"function_call_output","id":"fco_del","name":"create_thread","output":[
            {"type":"output_text","text":"Delegated prompt"},
            {"type":"encrypted_content","encrypted_content":"enc-del-payload"}
        ]}}),
        json!({"type":"event_msg","payload":{"type":"item_completed","turn_id":"t2","item":{
            "type":"AgentMessage",
            "id":"msg_ev",
            "content":[
                {"type":"Text","text":"Event reply"},
                {"type":"encrypted_content","encrypted_content":"enc-ev-payload"}
            ]
        }}}),
    ]);

    let (transcript, sink) = read_exact(&valid, "source").await.unwrap();
    assert_eq!(transcript.title, "Check memory");

    let mut saw_tool_return = false;
    let mut saw_asst = false;
    for message in &sink.messages {
        for part in &message.parts {
            match part {
                ExactPart::ToolReturn {
                    call_id,
                    output,
                    projection,
                    ..
                } if call_id == "call_1" => {
                    saw_tool_return = true;
                    assert_eq!(projection.len(), 1);
                    match output {
                        maka_agent_facts::tool_output::ToolOutput::Json(value) => {
                            assert_eq!(value.as_array().unwrap().len(), 2);
                            assert_eq!(value[1]["encrypted_content"], "enc-tool-payload");
                        }
                        other => panic!("expected raw JSON tool output, got {other:?}"),
                    }
                }
                ExactPart::Model {
                    part: maka_agent_facts::model::ModelPart::Text { text, .. },
                } if text.chunks().collect::<String>() == "Done." => {
                    saw_asst = true;
                }
                _ => {}
            }
        }
    }
    assert!(saw_tool_return);
    assert!(saw_asst);

    // Malformed encrypted_content (missing or non-string payload) still fails closed.
    let bad_tool = lines(vec![
        meta(),
        json!({"type":"response_item","payload":{"type":"function_call","call_id":"call_1","name":"exec","arguments":"{}"}}),
        json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"call_1","output":[{"type":"encrypted_content","encrypted_content":42}]}}),
    ]);
    assert!(matches!(
        read_exact(&bad_tool, "source").await,
        Err(Error::Unsupported(_))
    ));

    let bad_asst = lines(vec![
        meta(),
        json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"encrypted_content"}]}}),
    ]);
    assert!(matches!(
        read_exact(&bad_asst, "source").await,
        Err(Error::Unsupported(_))
    ));
}

#[tokio::test]
async fn codex_skips_nul_padded_lines_without_masking_corruption() {
    let mut raw = lines(vec![
        meta(),
        json!({"type":"event_msg","payload":{"type":"user_message","message":"Before hole"}}),
    ]);
    raw.extend(std::iter::repeat_n(0u8, 3991));
    raw.push(b'\n');
    raw.extend_from_slice(&lines(vec![
        json!({"type":"event_msg","payload":{"type":"agent_message","message":"After hole"}}),
    ]));

    let (exact_transcript, exact_sink) = read_exact(&raw, "source").await.unwrap();
    assert_eq!(exact_transcript.title, "Before hole");
    assert_eq!(exact_transcript.fingerprint.bytes, raw.len() as u64);
    assert!(!exact_transcript.fingerprint.incomplete_tail);
    assert_eq!(exact_sink.raw_records, 4);
    assert_eq!(exact_sink.messages.len(), 2);

    let legacy = read(&raw, "source").await.unwrap();
    assert_eq!(legacy.records.len(), 2);

    // Non-NUL corruption on an interior line must still fail closed with Error::Decode.
    let mut corrupt = lines(vec![
        meta(),
        json!({"type":"event_msg","payload":{"type":"user_message","message":"Before corrupt"}}),
    ]);
    corrupt.extend_from_slice(b"\0{broken}\n");
    assert!(matches!(
        read_exact(&corrupt, "source").await,
        Err(Error::Decode { line: 3, .. })
    ));
    assert!(matches!(
        read(&corrupt, "source").await,
        Err(Error::Decode { line: 3, .. })
    ));
}

#[tokio::test]
async fn codex_accepts_forked_from_id_ancestor_session_meta_and_rejects_unrelated() {
    let forked = lines(vec![
        json!({
            "type": "session_meta",
            "payload": {
                "id": "child-session",
                "session_id": "parent-session",
                "forked_from_id": "parent-session",
                "cwd": "/work/child"
            }
        }),
        json!({
            "type": "session_meta",
            "payload": {
                "id": "parent-session",
                "forked_from_id": "root-session",
                "cwd": "/work/parent"
            }
        }),
        json!({
            "type": "session_meta",
            "payload": {
                "id": "root-session",
                "cwd": "/work/root"
            }
        }),
        json!({"type":"event_msg","payload":{"type":"user_message","message":"Continued from fork"}}),
    ]);

    let (exact_transcript, _) = read_exact(&forked, "child-session").await.unwrap();
    assert_eq!(exact_transcript.cwd.as_deref(), Some("/work/child"));
    assert_eq!(exact_transcript.title, "Continued from fork");

    let legacy = read(&forked, "child-session").await.unwrap();
    assert_eq!(legacy.cwd.as_deref(), Some("/work/child"));
    assert_eq!(legacy.title, "Continued from fork");

    // Unrelated secondary session_meta not declared via forked_from_id still fails closed.
    let unrelated = lines(vec![
        json!({"type":"session_meta","payload":{"id":"child-session","cwd":"/work/child"}}),
        json!({"type":"session_meta","payload":{"id":"intruder-session","cwd":"/work/other"}}),
        json!({"type":"event_msg","payload":{"type":"user_message","message":"Hello"}}),
    ]);
    assert!(matches!(
        read_exact(&unrelated, "child-session").await,
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        read(&unrelated, "child-session").await,
        Err(Error::Invalid(_))
    ));
}

#[tokio::test]
async fn codex_handles_follow_up_async_tool_outputs_for_completed_call_id() {
    use maka_agent_facts::history_snapshot::HistoricalRole;
    use maka_session_import::ExactPart;

    let rollout = lines(vec![
        meta(),
        json!({"type":"turn_context","payload":{"turn_id":"turn-exec","model":"gpt-6"}}),
        json!({"type":"event_msg","payload":{"type":"user_message","message":"Run batch check"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Run batch check"}]}}),
        json!({"type":"response_item","payload":{
            "type":"custom_tool_call",
            "id":"ctc_exec",
            "status":"completed",
            "call_id":"call_exec_1",
            "name":"exec",
            "input":"await Promise.all([a(), b()])"
        }}),
        json!({"type":"response_item","payload":{
            "type":"custom_tool_call_output",
            "id":"ctco_1",
            "call_id":"call_exec_1",
            "output":"{\"status\":\"running\",\"cell_id\":101}"
        }}),
        json!({"type":"response_item","payload":{
            "type":"function_call",
            "id":"fc_wait",
            "call_id":"call_wait_1",
            "name":"wait",
            "arguments":"{\"cell_id\":101}"
        }}),
        json!({"type":"response_item","payload":{
            "type":"function_call_output",
            "id":"fco_wait",
            "call_id":"call_wait_1",
            "output":"waiting"
        }}),
        json!({"type":"response_item","payload":{
            "type":"custom_tool_call_output",
            "id":"ctco_2",
            "call_id":"call_exec_1",
            "name":"exec",
            "output":"{\"id\":10001,\"exit\":0,\"out\":\"\"}"
        }}),
        json!({"type":"response_item","payload":{
            "type":"custom_tool_call_output",
            "id":"ctco_3",
            "call_id":"call_exec_1",
            "name":"exec",
            "output":"{\"id\":10002,\"exit\":0,\"out\":\"done\"}"
        }}),
    ]);

    let (transcript, sink) = read_exact(&rollout, "source").await.unwrap();
    assert_eq!(transcript.title, "Run batch check");

    let tool_returns: Vec<_> = sink
        .messages
        .iter()
        .filter(|m| m.role == HistoricalRole::Tool)
        .collect();
    assert_eq!(tool_returns.len(), 2);
    assert!(matches!(
        &tool_returns[0].parts[0],
        ExactPart::ToolReturn { call_id, name, .. } if call_id == "call_exec_1" && name == "exec"
    ));
    assert!(matches!(
        &tool_returns[1].parts[0],
        ExactPart::ToolReturn { call_id, name, .. } if call_id == "call_wait_1" && name == "wait"
    ));

    let follow_ups: Vec<_> = sink
        .messages
        .iter()
        .filter(|m| m.role == HistoricalRole::Context)
        .collect();
    assert_eq!(follow_ups.len(), 2);
    assert!(matches!(
        &follow_ups[0].parts[0],
        ExactPart::Input { content, .. } if content.text == "{\"id\":10001,\"exit\":0,\"out\":\"\"}"
    ));
    assert!(matches!(
        &follow_ups[1].parts[0],
        ExactPart::Input { content, .. } if content.text == "{\"id\":10002,\"exit\":0,\"out\":\"done\"}"
    ));
    assert_eq!(follow_ups[0].turn_ordinal, tool_returns[0].turn_ordinal);
    assert_eq!(follow_ups[1].turn_ordinal, tool_returns[0].turn_ordinal);

    let legacy = read(&rollout, "source").await.unwrap();
    let note_texts: Vec<&str> = legacy
        .records
        .iter()
        .filter_map(|r| match &r.content {
            Content::Note { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        note_texts,
        vec![
            "{\"id\":10001,\"exit\":0,\"out\":\"\"}",
            "{\"id\":10002,\"exit\":0,\"out\":\"done\"}",
        ]
    );

    // An orphaned custom_tool_call_output with an unseen call_id must still fail closed.
    let orphan = lines(vec![
        meta(),
        json!({"type":"response_item","payload":{
            "type":"custom_tool_call_output",
            "id":"ctco_orphan",
            "call_id":"call_never_seen",
            "name":"exec",
            "output":"{\"id\":99999,\"exit\":0,\"out\":\"\"}"
        }}),
    ]);
    assert!(matches!(
        read_exact(&orphan, "source").await,
        Err(Error::Unsupported(_))
    ));
}
