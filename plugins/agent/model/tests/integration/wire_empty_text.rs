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

use bytes::Bytes;
use maka_agent_facts::language::Language;
use maka_agent_facts::model::prompt_source::source::{
    AssistantRecipe as Part, ByteCursor, ByteSource, ChargedBuffer, DecodedTextMeasure, JsonSource,
    MessageMetadata, MessageRecipe, MessageRole, MessageSource, ReadSource, RecipeCursor,
    RecipeSource, SourceBudget, SourceBytes, SourceRead, TextEncoding, TextSource, ToolCallKind,
    ToolInputRecipe, generated::GeneratedRecipes,
};
use maka_agent_facts::model::{PlaintextReasoningReplay, PlaintextResponses};
use maka_model::{
    ModelPreparationResources, PreparationPolicy, ProviderAuth, ProviderConfig, ProviderKind,
    WireEncoding,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

struct CountingBytes(Bytes, bool, Arc<AtomicUsize>);
struct SliceCursor(Bytes, usize);

impl ByteSource for CountingBytes {
    fn len(&self) -> Option<u64> {
        self.1.then_some(self.0.len() as u64)
    }
    fn open(&self, _: Arc<dyn SourceBudget>) -> Box<dyn ByteCursor> {
        self.2.fetch_add(1, Ordering::Relaxed);
        Box::new(SliceCursor(self.0.clone(), 0))
    }
}

impl ByteCursor for SliceCursor {
    fn read_chunk(&mut self, mut buf: ChargedBuffer) -> ReadSource<'_> {
        Box::pin(async move {
            let n = (self.0.len() - self.1).min(buf.as_mut().len());
            buf.as_mut()[..n].copy_from_slice(&self.0[self.1..self.1 + n]);
            self.1 += n;
            Ok(SourceRead {
                buffer: buf,
                bytes_read: n,
                eof: self.1 == self.0.len(),
            })
        })
    }
}

struct OneMsg(GeneratedRecipes<MessageRecipe>);
impl RecipeSource<MessageRecipe> for OneMsg {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn open(&self, start: usize) -> Box<dyn RecipeCursor<MessageRecipe>> {
        self.0.open(start)
    }
}
impl MessageSource for OneMsg {
    fn open_metadata(&self, start: usize) -> Box<dyn RecipeCursor<MessageMetadata>> {
        let empty = Arc::new(GeneratedRecipes::new(Vec::new()));
        GeneratedRecipes::new(vec![MessageMetadata {
            message_index: 0,
            is_pinned_memory: false,
            logical_identity: Arc::from("m0"),
            role: MessageRole::Assistant,
            last_is_tool_result: false,
            is_native_checkpoint: false,
            local_tool_names: empty.clone(),
            settled_tool_call_ids: empty,
        }])
        .open(start)
    }
}

struct Wire(WireEncoding, ModelPreparationResources);
impl Wire {
    fn new(kind: ProviderKind) -> Self {
        let provider = ProviderConfig {
            remote: None,
            image_input: None,
            adapter: None,
            connection_id: None,
            capabilities: Default::default(),
            kind,
            model: "fixture".into(),
            base_url: "http://127.0.0.1:1".into(),
            auth: ProviderAuth::ApiKey("test".into()),
            headers: Default::default(),
            network: Default::default(),
            body_overlay: None,
            request_compression: Default::default(),
            input_modalities: Default::default(),
            media_transport: Default::default(),
        };
        let enc = WireEncoding::new(Language::EN, &provider, &json!({}), &[]).unwrap();
        let res = ModelPreparationResources::new(PreparationPolicy {
            staging_bytes: 16 * 1024 * 1024,
            resident_bytes: 16 * 1024 * 1024,
            progress_bytes: 512 * 1024,
            work_bytes: 256 * 1024,
        })
        .unwrap();
        Self(enc, res)
    }
    fn msg(parts: Vec<Part>) -> Arc<OneMsg> {
        Arc::new(OneMsg(GeneratedRecipes::new(vec![
            MessageRecipe::Assistant {
                content: Arc::new(GeneratedRecipes::new(parts)),
                provider_options: None,
            },
        ])))
    }
    async fn count(&self, parts: &[Part]) {
        self.0
            .count_source(Self::msg(parts.to_vec()), self.1.clone())
            .await
            .unwrap();
    }
    async fn render(&self, parts: Vec<Part>) -> Vec<Value> {
        let wire = self
            .0
            .prepare_source(Self::msg(parts), self.1.clone())
            .await
            .unwrap();
        let (mut cursor, mut out, mut buf) = (wire.source.open(0), Vec::new(), Vec::new());
        while let Some(chunk) = cursor.next().await.unwrap() {
            if chunk.item_start {
                buf.clear();
            }
            buf.extend_from_slice(&chunk.bytes);
            if chunk.item_end {
                out.push(serde_json::from_slice(&buf).unwrap());
            }
        }
        out
    }
    async fn err(&self, parts: Vec<Part>, needle: &str) {
        let e = self
            .0
            .prepare_source(Self::msg(parts), self.1.clone())
            .await
            .err()
            .unwrap();
        assert!(e.to_string().contains(needle), "got '{e}'");
    }
}

enum Src {
    Measured(&'static [u8]),
    Utf8(bool),
    Json(bool),
    Inline,
}

fn text_src(raw: &'static [u8], kind: Src) -> (TextSource, Arc<AtomicUsize>) {
    let opens = Arc::new(AtomicUsize::new(0));
    let bytes = Bytes::from_static(raw);
    let backed = |k| SourceBytes::Source(Arc::new(CountingBytes(bytes.clone(), k, opens.clone())));
    let text = match kind {
        Src::Inline => TextSource::new(SourceBytes::Inline(bytes), TextEncoding::JsonString),
        Src::Utf8(k) => TextSource::new(backed(k), TextEncoding::Utf8),
        Src::Json(k) => TextSource::new(backed(k), TextEncoding::JsonString),
        Src::Measured(dec) => TextSource::measured(
            backed(false),
            TextEncoding::JsonString,
            DecodedTextMeasure {
                bytes: dec.len() as u64,
                sha256: Sha256::digest(dec).into(),
            },
        ),
    };
    (text, opens)
}

fn txt(text: TextSource) -> Part {
    Part::Text {
        text,
        provider_options: None,
    }
}
fn rsn(text: TextSource, provider_options: Option<JsonSource>) -> Part {
    Part::Reasoning {
        text,
        provider_options,
    }
}
fn call(id: &'static str) -> Part {
    let u = |s| {
        TextSource::new(
            SourceBytes::Inline(Bytes::from_static(s)),
            TextEncoding::Utf8,
        )
    };
    Part::ToolCall {
        tool_call_id: u(id.as_bytes()),
        tool_name: u(b"read"),
        input: ToolInputRecipe::Json(JsonSource::new(SourceBytes::Inline(Bytes::from_static(
            br#"{"p":1}"#,
        )))),
        kind: ToolCallKind::Function,
        provider_executed: None,
        provider_options: None,
    }
}

#[tokio::test]
async fn chat_wire_empty_text_fast_paths_reasoning_and_ordering() {
    let wire = Wire::new(ProviderKind::OpenaiChatCompletions);
    let j = |raw| text_src(raw, Src::Json(true)).0;

    for (raw, kind, has_call, expected_opens, content) in [
        (
            br#""""#.as_slice(),
            Src::Measured(b""),
            true,
            0,
            Value::Null,
        ),
        (br#""hi""#, Src::Measured(b"hi"), true, 0, json!("hi")),
        (b"", Src::Utf8(true), true, 0, Value::Null),
        (b"hi", Src::Utf8(true), true, 0, json!("hi")),
        (b"hi", Src::Utf8(false), true, 1, json!("hi")),
        (br#""""#, Src::Json(true), true, 1, Value::Null),
        (br#""""#, Src::Inline, true, 0, Value::Null),
        (br#""ok""#, Src::Json(true), false, 0, json!("ok")),
        (br#""hi""#, Src::Json(true), true, 0, json!("hi")),
        (br#""hi""#, Src::Json(false), true, 1, json!("hi")),
    ] {
        let (text, opens) = text_src(raw, kind);
        let parts = if has_call {
            vec![txt(text), call("c1")]
        } else {
            vec![txt(text)]
        };
        wire.count(&parts).await;
        assert_eq!(opens.load(Ordering::Relaxed), expected_opens);
        let item = &wire.render(parts).await[0];
        assert_eq!(item.get("content"), Some(&content));
        if has_call {
            assert_eq!(item["tool_calls"][0]["id"], json!("c1"));
        }
    }

    let mixed = &wire
        .render(vec![txt(j(br#""""#)), txt(j(br#""Later""#)), call("c2")])
        .await[0];
    assert_eq!(mixed.get("content"), Some(&json!("Later")));
    assert_eq!(
        wire.render(vec![txt(j(br#""""#))]).await[0].get("content"),
        Some(&json!(""))
    );

    let no_r = &wire.render(vec![rsn(j(br#""""#), None)]).await[0];
    assert!(no_r.get("reasoning_content").is_none() && no_r.get("reasoning").is_none());

    let (r_text, r_opens) = text_src(br#""Thinking""#, Src::Json(true));
    let r_parts = vec![rsn(r_text, None)];
    wire.count(&r_parts).await;
    assert_eq!(r_opens.load(Ordering::Relaxed), 0);
    assert_eq!(
        wire.render(r_parts).await[0].get("reasoning_content"),
        Some(&json!("Thinking"))
    );
    wire.err(vec![rsn(j(b"ab"), None)], "lacks opening quote")
        .await;

    for (raw, known, needle) in [
        (b"".as_slice(), true, "incomplete JSON string source"),
        (br#"""#, true, "incomplete JSON string source"),
        (br#""a"#, true, "incomplete JSON string source"),
        (b"ab", true, "lacks opening quote"),
        (b"abc", true, "lacks opening quote"),
        (b"abc", false, "lacks opening quote"),
    ] {
        wire.err(
            vec![txt(text_src(raw, Src::Json(known)).0), call("bad")],
            needle,
        )
        .await;
    }
}

#[tokio::test]
async fn responses_wire_empty_text_checks_preserve_plaintext_reasoning_and_replay_contracts() {
    let j = |raw| text_src(raw, Src::Json(true)).0;
    let plaintext = Wire::new(ProviderKind::OpenResponses(PlaintextResponses {
        reasoning_replay: PlaintextReasoningReplay::PlaintextContent,
        compatibility: None,
    }));
    let (step1, step1_opens) = text_src(br#""Step 1""#, Src::Json(true));
    let parts = vec![rsn(j(br#""""#), None), rsn(step1, None)];
    plaintext.count(&parts).await;
    assert_eq!(step1_opens.load(Ordering::Relaxed), 0);
    let items = plaintext.render(parts).await;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["type"], json!("reasoning"));
    assert_eq!(items[0]["content"][0]["text"], json!("Step 1"));
    plaintext
        .err(vec![rsn(j(b"ab"), None)], "lacks opening quote")
        .await;

    let replay = Wire::new(ProviderKind::OpenaiResponses {
        freeform_tools: true,
    });
    let opts = Some(JsonSource::new(SourceBytes::Inline(Bytes::from_static(
        br#"{"openai":{"responsesReplay":{"version":1,"fields":{"type":"reasoning","summary":[]}}}}"#,
    ))));
    assert_eq!(
        replay.render(vec![rsn(j(br#""""#), opts.clone())]).await[0]["type"],
        json!("reasoning")
    );

    let (nonempty, rp_opens) = text_src(br#""nonempty""#, Src::Json(true));
    replay
        .err(
            vec![rsn(nonempty, opts.clone())],
            "omitted its canonical text",
        )
        .await;
    assert_eq!(rp_opens.load(Ordering::Relaxed), 0);
    replay
        .err(vec![rsn(j(b"ab"), opts)], "lacks opening quote")
        .await;
}

#[tokio::test]
async fn responses_wire_replay_preserves_encrypted_content_in_standard_and_raw_text_messages() {
    let j = |raw| text_src(raw, Src::Json(true)).0;
    let wire = Wire::new(ProviderKind::OpenaiResponses {
        freeform_tools: true,
    });

    let text_part = |raw: &'static [u8], opts: serde_json::Value| Part::Text {
        text: j(raw),
        provider_options: Some(JsonSource::new(SourceBytes::Inline(Bytes::from(
            serde_json::to_vec(&opts).unwrap(),
        )))),
    };

    // 1. Standard multi-block assistant message with encrypted_content does not disturb offset slicing.
    let standard_item = json!({
        "type": "message",
        "id": "msg_std",
        "role": "assistant",
        "status": "completed",
        "content": [
            {"type": "output_text", "text": "Hello "},
            {"type": "encrypted_content", "encrypted_content": "opaque-cipher-1"},
            {"type": "output_text", "text": "world"}
        ]
    });
    let standard_replay =
        maka_provider_protocol::responses::replay::capture(&standard_item).unwrap();
    let standard_rendered = wire
        .render(vec![text_part(
            br#""Hello world""#,
            json!({"openai": {"responsesReplay": standard_replay}}),
        )])
        .await;
    assert_eq!(standard_rendered, vec![standard_item]);

    // 2. Mixed rawText (citation markers) + encrypted_content preserves raw_mode and emits opaque block verbatim.
    let cited_item = json!({
        "type": "message",
        "id": "msg_cited",
        "role": "assistant",
        "status": "completed",
        "content": [
            {"type": "output_text", "text": "See \u{e200}cite\u{e202}turn0search0\u{e201}"},
            {"type": "encrypted_content", "encrypted_content": "opaque-cipher-2"},
            {"type": "output_text", "text": " done"}
        ]
    });
    let cited_replay = maka_provider_protocol::responses::replay::capture(&cited_item).unwrap();
    let cited_rendered = wire
        .render(vec![text_part(
            br#""See  done""#,
            json!({"openai": {"responsesReplay": cited_replay}}),
        )])
        .await;
    assert_eq!(cited_rendered, vec![cited_item]);

    // 3. Fail-closed checks on malformed encrypted_content replay metadata.
    let bad_nonzero_bytes = json!({
        "openai": {
            "responsesReplay": {
                "version": 1,
                "fields": {"type": "message", "role": "assistant"},
                "textField": "content",
                "parts": [
                    {
                        "bytes": 3,
                        "key": "encrypted_content",
                        "fields": {"type": "encrypted_content", "encrypted_content": "abc"}
                    }
                ]
            }
        }
    });
    wire.err(
        vec![text_part(br#""abc""#, bad_nonzero_bytes)],
        "invalid accepted Responses encrypted content length",
    )
    .await;

    let bad_missing_field = json!({
        "openai": {
            "responsesReplay": {
                "version": 1,
                "fields": {"type": "message", "role": "assistant"},
                "textField": "content",
                "parts": [
                    {
                        "bytes": 0,
                        "key": "encrypted_content",
                        "fields": {"type": "encrypted_content"}
                    }
                ]
            }
        }
    });
    wire.err(
        vec![text_part(br#""""#, bad_missing_field)],
        "accepted Responses encrypted content missing",
    )
    .await;

    let bad_non_string = json!({
        "openai": {
            "responsesReplay": {
                "version": 1,
                "fields": {"type": "message", "role": "assistant"},
                "textField": "content",
                "parts": [
                    {
                        "bytes": 0,
                        "key": "encrypted_content",
                        "fields": {"type": "encrypted_content", "encrypted_content": 123}
                    }
                ]
            }
        }
    });
    wire.err(vec![text_part(br#""""#, bad_non_string)], "string")
        .await;

    let bad_with_raw_text = json!({
        "openai": {
            "responsesReplay": {
                "version": 1,
                "fields": {"type": "message", "role": "assistant"},
                "textField": "content",
                "parts": [
                    {
                        "bytes": 0,
                        "key": "encrypted_content",
                        "fields": {"type": "encrypted_content", "encrypted_content": "abc"},
                        "rawText": ""
                    }
                ]
            }
        }
    });
    wire.err(
        vec![text_part(br#""""#, bad_with_raw_text)],
        "invalid accepted Responses encrypted content metadata",
    )
    .await;

    let bad_in_reasoning = Some(JsonSource::new(SourceBytes::Inline(Bytes::from(
        serde_json::to_vec(&json!({
            "openai": {
                "responsesReplay": {
                    "version": 1,
                    "fields": {"type": "reasoning"},
                    "textField": "summary",
                    "parts": [
                        {
                            "bytes": 0,
                            "key": "encrypted_content",
                            "fields": {"type": "encrypted_content", "encrypted_content": "abc"}
                        }
                    ]
                }
            }
        }))
        .unwrap(),
    ))));
    wire.err(
        vec![rsn(j(br#""""#), bad_in_reasoning)],
        "invalid accepted Responses encrypted content metadata",
    )
    .await;
}
