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
use maka_agent_facts::{
    language::Language,
    model::{
        PlaintextReasoningReplay, PlaintextResponses, ToolInput,
        prompt::{AssistantPart, Message},
        prompt_source::{
            WireSource,
            source::{
                AssistantRecipe, ByteCursor, ByteSource, ChargedBuffer, IdentifiedText, JsonSource,
                MessageMetadata, MessageRecipe, MessageRole, MessageSource, NextRecipe, ReadSource,
                RecipeCursor, RecipeSource, SourceBudget, SourceBytes, SourceRead, TextEncoding,
                TextSource, ToolCallKind, ToolInputRecipe, generated::GeneratedMessages,
            },
        },
    },
};
use maka_model::{
    ModelError, ModelPreparationResources, PreparationPolicy, ProviderAuth, ProviderConfig,
    ProviderKind, WireEncoding,
};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

struct CountingBytes {
    bytes: Bytes,
    known_len: bool,
    opens: Arc<AtomicUsize>,
}

impl CountingBytes {
    fn json_string(raw: &'static [u8], known_len: bool) -> (TextSource, Arc<AtomicUsize>) {
        let opens = Arc::new(AtomicUsize::new(0));
        let source = Arc::new(Self {
            bytes: Bytes::from_static(raw),
            known_len,
            opens: opens.clone(),
        });
        (
            TextSource::new(SourceBytes::Source(source), TextEncoding::JsonString),
            opens,
        )
    }
}

struct SliceCursor {
    bytes: Bytes,
    pos: usize,
}

impl ByteSource for CountingBytes {
    fn len(&self) -> Option<u64> {
        self.known_len.then_some(self.bytes.len() as u64)
    }

    fn open(&self, _budget: Arc<dyn SourceBudget>) -> Box<dyn ByteCursor> {
        self.opens.fetch_add(1, Ordering::Relaxed);
        Box::new(SliceCursor {
            bytes: self.bytes.clone(),
            pos: 0,
        })
    }
}

impl ByteCursor for SliceCursor {
    fn read_chunk(&mut self, mut buffer: ChargedBuffer) -> ReadSource<'_> {
        Box::pin(async move {
            let remaining = self.bytes.len() - self.pos;
            let n = remaining.min(buffer.as_mut().len());
            buffer.as_mut()[..n].copy_from_slice(&self.bytes[self.pos..self.pos + n]);
            self.pos += n;
            Ok(SourceRead {
                buffer,
                bytes_read: n,
                eof: self.pos == self.bytes.len(),
            })
        })
    }
}

struct VecRecipes<T>(Vec<T>);

struct VecCursor<T> {
    items: Vec<T>,
    index: usize,
}

impl<T: Clone + Send + Sync + 'static> RecipeSource<T> for VecRecipes<T> {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn open(&self, start: usize) -> Box<dyn RecipeCursor<T>> {
        Box::new(VecCursor {
            items: self.0.clone(),
            index: start,
        })
    }
}

impl<T: Clone + Send + 'static> RecipeCursor<T> for VecCursor<T> {
    fn next(&mut self) -> NextRecipe<'_, T> {
        Box::pin(async move {
            let item = self.items.get(self.index).cloned();
            if item.is_some() {
                self.index += 1;
            }
            Ok(item)
        })
    }
}

impl MessageSource for VecRecipes<MessageRecipe> {
    fn open_metadata(&self, start: usize) -> Box<dyn RecipeCursor<MessageMetadata>> {
        let empty: Arc<dyn RecipeSource<IdentifiedText>> = Arc::new(VecRecipes(Vec::new()));
        let metadata = self
            .0
            .iter()
            .enumerate()
            .map(|(message_index, _)| MessageMetadata {
                message_index,
                is_pinned_memory: false,
                logical_identity: Arc::from(format!("msg-{message_index}")),
                role: MessageRole::Assistant,
                last_is_tool_result: false,
                is_native_checkpoint: false,
                local_tool_names: empty.clone(),
                settled_tool_call_ids: empty.clone(),
            })
            .collect();
        Box::new(VecCursor {
            items: metadata,
            index: start,
        })
    }
}

fn resources() -> ModelPreparationResources {
    ModelPreparationResources::new(PreparationPolicy {
        staging_bytes: 16 * 1024 * 1024,
        resident_bytes: 16 * 1024 * 1024,
        progress_bytes: 512 * 1024,
        work_bytes: 256 * 1024,
    })
    .unwrap()
}

fn encoding_for(kind: ProviderKind) -> WireEncoding {
    let provider = ProviderConfig {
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
    WireEncoding::new(Language::EN, &provider, &json!({}), &[]).unwrap()
}

fn utf8_text(value: &'static str) -> TextSource {
    TextSource::new(
        SourceBytes::Inline(Bytes::from_static(value.as_bytes())),
        TextEncoding::Utf8,
    )
}

fn json_source(value: &Value) -> JsonSource {
    JsonSource::new(SourceBytes::Inline(Bytes::from(
        serde_json::to_vec(value).unwrap(),
    )))
}

fn tool_call_recipe(id: &'static str) -> AssistantRecipe {
    AssistantRecipe::ToolCall {
        tool_call_id: utf8_text(id),
        tool_name: utf8_text("read"),
        input: ToolInputRecipe::Json(json_source(&json!({"path": "a.txt"}))),
        kind: ToolCallKind::Function,
        provider_executed: None,
        provider_options: None,
    }
}

fn tool_call_part(id: &str) -> AssistantPart {
    AssistantPart::ToolCall {
        tool_call_id: id.into(),
        tool_name: "read".into(),
        input: ToolInput::Json(json!({"path": "a.txt"})),
        provider_executed: None,
        provider_options: None,
    }
}

async fn try_collect_wire_items(source: &dyn WireSource) -> Result<Vec<Vec<u8>>, ModelError> {
    let mut cursor = source.open(0);
    let mut items = Vec::new();
    let mut current: Option<Vec<u8>> = None;
    while let Some(chunk) = cursor.next().await? {
        if chunk.item_start {
            current = Some(Vec::new());
        }
        if let Some(bytes) = current.as_mut() {
            bytes.extend_from_slice(&chunk.bytes);
        }
        if chunk.item_end {
            items.push(current.take().unwrap());
        }
    }
    Ok(items)
}

#[tokio::test]
async fn chat_wire_matches_reference_for_text_before_tool_call_and_skips_compile_decode() {
    let encoding = encoding_for(ProviderKind::OpenaiChatCompletions);
    let res = resources();

    let (plain_text, plain_opens) = CountingBytes::json_string(br#""Plain reply""#, true);
    let plain_recipes = Arc::new(VecRecipes(vec![MessageRecipe::Assistant {
        content: Arc::new(VecRecipes(vec![AssistantRecipe::Text {
            text: plain_text,
            provider_options: None,
        }])),
        provider_options: None,
    }]));
    let _plan = encoding
        .count_source(plain_recipes.clone(), res.clone())
        .await
        .unwrap();
    assert_eq!(plain_opens.load(Ordering::Relaxed), 0);

    let plain_wire = encoding
        .prepare_source(plain_recipes, res.clone())
        .await
        .unwrap();
    let plain_bytes = try_collect_wire_items(plain_wire.source.as_ref())
        .await
        .unwrap();

    let plain_ref = encoding
        .prepare_source(
            Arc::new(GeneratedMessages::new(&[Message::Assistant {
                content: vec![AssistantPart::Text {
                    text: "Plain reply".into(),
                    provider_options: None,
                }],
                provider_options: None,
            }])),
            res.clone(),
        )
        .await
        .unwrap();
    assert_eq!(
        plain_bytes,
        try_collect_wire_items(plain_ref.source.as_ref())
            .await
            .unwrap()
    );

    for known_len in [true, false] {
        let (lead_text, lead_opens) = CountingBytes::json_string(br#""Checking now""#, known_len);
        let recipes = Arc::new(VecRecipes(vec![MessageRecipe::Assistant {
            content: Arc::new(VecRecipes(vec![
                AssistantRecipe::Text {
                    text: lead_text,
                    provider_options: None,
                },
                tool_call_recipe("call_1"),
            ])),
            provider_options: None,
        }]));
        let _plan = encoding
            .count_source(recipes.clone(), res.clone())
            .await
            .unwrap();
        assert_eq!(
            lead_opens.load(Ordering::Relaxed),
            if known_len { 0 } else { 1 }
        );

        let wire = encoding.prepare_source(recipes, res.clone()).await.unwrap();
        let actual = try_collect_wire_items(wire.source.as_ref()).await.unwrap();
        let reference = encoding
            .prepare_source(
                Arc::new(GeneratedMessages::new(&[Message::Assistant {
                    content: vec![
                        AssistantPart::Text {
                            text: "Checking now".into(),
                            provider_options: None,
                        },
                        tool_call_part("call_1"),
                    ],
                    provider_options: None,
                }])),
                res.clone(),
            )
            .await
            .unwrap();
        assert_eq!(
            actual,
            try_collect_wire_items(reference.source.as_ref())
                .await
                .unwrap()
        );
        let parsed: Value = serde_json::from_slice(&actual[0]).unwrap();
        assert_eq!(parsed["content"], json!("Checking now"));
        assert_eq!(parsed["tool_calls"][0]["id"], json!("call_1"));
    }

    let (empty_only, _) = CountingBytes::json_string(br#""""#, true);
    let empty_call_wire = encoding
        .prepare_source(
            Arc::new(VecRecipes(vec![MessageRecipe::Assistant {
                content: Arc::new(VecRecipes(vec![
                    AssistantRecipe::Text {
                        text: empty_only,
                        provider_options: None,
                    },
                    tool_call_recipe("call_2"),
                ])),
                provider_options: None,
            }])),
            res.clone(),
        )
        .await
        .unwrap();
    let empty_call_items = try_collect_wire_items(empty_call_wire.source.as_ref())
        .await
        .unwrap();
    let parsed_null: Value = serde_json::from_slice(&empty_call_items[0]).unwrap();
    assert!(parsed_null["content"].is_null());

    let (empty_first, _) = CountingBytes::json_string(br#""""#, true);
    let (nonempty_second, _) = CountingBytes::json_string(br#""Later""#, true);
    let mixed_wire = encoding
        .prepare_source(
            Arc::new(VecRecipes(vec![MessageRecipe::Assistant {
                content: Arc::new(VecRecipes(vec![
                    AssistantRecipe::Text {
                        text: empty_first,
                        provider_options: None,
                    },
                    AssistantRecipe::Text {
                        text: nonempty_second,
                        provider_options: None,
                    },
                    tool_call_recipe("call_3"),
                ])),
                provider_options: None,
            }])),
            res.clone(),
        )
        .await
        .unwrap();
    let mixed_items = try_collect_wire_items(mixed_wire.source.as_ref())
        .await
        .unwrap();
    let parsed_mixed: Value = serde_json::from_slice(&mixed_items[0]).unwrap();
    assert_eq!(parsed_mixed["content"], json!("Later"));

    let (pure_empty, _) = CountingBytes::json_string(br#""""#, true);
    let pure_empty_wire = encoding
        .prepare_source(
            Arc::new(VecRecipes(vec![MessageRecipe::Assistant {
                content: Arc::new(VecRecipes(vec![AssistantRecipe::Text {
                    text: pure_empty,
                    provider_options: None,
                }])),
                provider_options: None,
            }])),
            res.clone(),
        )
        .await
        .unwrap();
    let pure_empty_items = try_collect_wire_items(pure_empty_wire.source.as_ref())
        .await
        .unwrap();
    let parsed_empty: Value = serde_json::from_slice(&pure_empty_items[0]).unwrap();
    assert_eq!(parsed_empty["content"], json!(""));

    for invalid in [b"ab".as_slice(), b"abc".as_slice()] {
        let (bad_text, _) = CountingBytes::json_string(invalid, true);
        let result = encoding
            .prepare_source(
                Arc::new(VecRecipes(vec![MessageRecipe::Assistant {
                    content: Arc::new(VecRecipes(vec![
                        AssistantRecipe::Text {
                            text: bad_text,
                            provider_options: None,
                        },
                        tool_call_recipe("call_bad"),
                    ])),
                    provider_options: None,
                }])),
                res.clone(),
            )
            .await;
        match result {
            Err(_) => {}
            Ok(wire) => {
                assert!(
                    try_collect_wire_items(wire.source.as_ref()).await.is_err(),
                    "invalid JsonString {:?} must be rejected",
                    invalid
                );
            }
        }
    }
}

#[tokio::test]
async fn responses_wire_empty_text_checks_preserve_plaintext_reasoning_and_replay_contracts() {
    let res = resources();

    let plaintext_encoding = encoding_for(ProviderKind::OpenResponses(PlaintextResponses {
        reasoning_replay: PlaintextReasoningReplay::PlaintextContent,
        compatibility: None,
    }));
    let (empty_reasoning, _) = CountingBytes::json_string(br#""""#, true);
    let (nonempty_reasoning, reasoning_opens) = CountingBytes::json_string(br#""Step 1""#, true);
    let reasoning_recipes = Arc::new(VecRecipes(vec![MessageRecipe::Assistant {
        content: Arc::new(VecRecipes(vec![
            AssistantRecipe::Reasoning {
                text: empty_reasoning,
                provider_options: None,
            },
            AssistantRecipe::Reasoning {
                text: nonempty_reasoning,
                provider_options: None,
            },
        ])),
        provider_options: None,
    }]));
    let _plan = plaintext_encoding
        .count_source(reasoning_recipes.clone(), res.clone())
        .await
        .unwrap();
    assert_eq!(reasoning_opens.load(Ordering::Relaxed), 0);

    let wire = plaintext_encoding
        .prepare_source(reasoning_recipes, res.clone())
        .await
        .unwrap();
    let items = try_collect_wire_items(wire.source.as_ref()).await.unwrap();
    assert_eq!(items.len(), 1);
    let parsed: Value = serde_json::from_slice(&items[0]).unwrap();
    assert_eq!(parsed["type"], json!("reasoning"));
    assert_eq!(parsed["content"][0]["text"], json!("Step 1"));

    let (bad_reasoning, _) = CountingBytes::json_string(b"ab", true);
    assert!(
        plaintext_encoding
            .prepare_source(
                Arc::new(VecRecipes(vec![MessageRecipe::Assistant {
                    content: Arc::new(VecRecipes(vec![AssistantRecipe::Reasoning {
                        text: bad_reasoning,
                        provider_options: None,
                    }])),
                    provider_options: None,
                }])),
                res.clone(),
            )
            .await
            .is_err()
    );

    let replay_encoding = encoding_for(ProviderKind::OpenaiResponses);
    let replay_options = Some(json_source(&json!({
        "openai": {
            "responsesReplay": {
                "version": 1,
                "fields": {
                    "type": "reasoning",
                    "summary": []
                }
            }
        }
    })));

    let (empty_replay_text, _) = CountingBytes::json_string(br#""""#, true);
    let ok_wire = replay_encoding
        .prepare_source(
            Arc::new(VecRecipes(vec![MessageRecipe::Assistant {
                content: Arc::new(VecRecipes(vec![AssistantRecipe::Reasoning {
                    text: empty_replay_text,
                    provider_options: replay_options.clone(),
                }])),
                provider_options: None,
            }])),
            res.clone(),
        )
        .await
        .unwrap();
    let ok_items = try_collect_wire_items(ok_wire.source.as_ref())
        .await
        .unwrap();
    let parsed_replay: Value = serde_json::from_slice(&ok_items[0]).unwrap();
    assert_eq!(parsed_replay["type"], json!("reasoning"));

    let (nonempty_replay_text, replay_opens) = CountingBytes::json_string(br#""nonempty""#, true);
    let err = replay_encoding
        .prepare_source(
            Arc::new(VecRecipes(vec![MessageRecipe::Assistant {
                content: Arc::new(VecRecipes(vec![AssistantRecipe::Reasoning {
                    text: nonempty_replay_text,
                    provider_options: replay_options,
                }])),
                provider_options: None,
            }])),
            res,
        )
        .await
        .err()
        .expect("nonempty canonical text without textField must fail");
    assert!(err.to_string().contains("omitted its canonical text"));
    assert_eq!(replay_opens.load(Ordering::Relaxed), 0);
}
