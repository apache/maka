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

use maka_agent_facts::{
    language::Language,
    model::{
        ToolInput,
        prompt::{AssistantPart, ContentPart, FileData, Message, ToolOutput},
        prompt_source::{WireSource, source::generated::GeneratedMessages},
    },
};
use maka_model::{
    ChatWirePrefix, ModelPreparationResources, PreparationPolicy, ProviderAuth, ProviderConfig,
    ProviderKind, WireEncoding,
};
use serde_json::json;
use std::sync::Arc;

const TINY_PNG_B64_A: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
const TINY_PNG_B64_B: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

fn resources() -> ModelPreparationResources {
    ModelPreparationResources::new(PreparationPolicy {
        staging_bytes: 8 * 1024 * 1024,
        resident_bytes: 8 * 1024 * 1024,
        progress_bytes: 256 * 1024,
        work_bytes: 256 * 1024,
    })
    .unwrap()
}

fn chat_encoding() -> WireEncoding {
    let provider = ProviderConfig {
        image_input: None,
        adapter: None,
        capabilities: Default::default(),
        kind: ProviderKind::OpenaiChatCompletions,
        model: "fixture".into(),
        base_url: "http://127.0.0.1:1".into(),
        auth: ProviderAuth::ApiKey("test".into()),
        headers: Default::default(),
        network: Default::default(),
        body_overlay: None,
        request_compression: Default::default(),
    };
    WireEncoding::new(Language::EN, &provider, &json!({}), &[]).unwrap()
}

async fn collect_wire_items(source: &dyn WireSource) -> Vec<(usize, Vec<u8>)> {
    let mut cursor = source.open(0);
    let mut items = Vec::new();
    let mut current: Option<(usize, Vec<u8>)> = None;
    while let Some(chunk) = cursor.next().await.unwrap() {
        if chunk.item_start {
            current = Some((chunk.message_index, Vec::new()));
        }
        if let Some((_, bytes)) = current.as_mut() {
            bytes.extend_from_slice(&chunk.bytes);
        }
        if chunk.item_end {
            items.push(current.take().unwrap());
        }
    }
    items
}

fn assistant_call(id: &str) -> Message {
    Message::Assistant {
        content: vec![AssistantPart::ToolCall {
            tool_call_id: id.into(),
            tool_name: "read".into(),
            input: ToolInput::Json(json!({"path": format!("{id}.png")})),
            provider_executed: None,
            provider_options: None,
        }],
        provider_options: None,
    }
}

fn tool_image(id: &str, png_b64: &str) -> Message {
    Message::tool(
        id,
        "read",
        ToolOutput::Content(vec![
            ContentPart::text(format!("caption {id}")),
            ContentPart::File {
                data: FileData::Data(png_b64.into()),
                media_type: "image/png".into(),
                provider_options: None,
            },
        ]),
    )
}

#[tokio::test]
async fn chat_wire_prefix_reuses_committed_prefix_across_consecutive_tool_images() {
    let encoding = chat_encoding();
    let res = resources();

    let mut messages = vec![
        Message::System {
            content: "You are a visual inspector.".into(),
            provider_options: None,
        },
        Message::user("Inspect images sequentially."),
    ];

    let recipes = Arc::new(GeneratedMessages::new(&messages));
    let (mut prefix, wire) = ChatWirePrefix::prepare(&encoding, recipes.clone(), res.clone(), None)
        .await
        .unwrap()
        .expect("initial text prefix should cache");
    assert_eq!(prefix.messages(), 2);
    let reference = encoding.prepare_source(recipes, res.clone()).await.unwrap();
    assert_eq!(wire.identity, reference.identity);
    assert_eq!(
        collect_wire_items(wire.source.as_ref()).await,
        collect_wire_items(reference.source.as_ref()).await
    );

    // Three consecutive tool steps where every step ends with a Tool image.
    for (step, img) in [
        ("c1", TINY_PNG_B64_A),
        ("c2", TINY_PNG_B64_B),
        ("c3", TINY_PNG_B64_A),
    ] {
        messages.push(assistant_call(step));
        messages.push(tool_image(step, img));

        let recipes = Arc::new(GeneratedMessages::new(&messages));
        let (next_prefix, wire) =
            ChatWirePrefix::prepare(&encoding, recipes.clone(), res.clone(), Some(prefix))
                .await
                .unwrap()
                .expect("consecutive tool-image step must retain and extend wire prefix");

        // Final Tool image stays in the step-local ephemeral tail while all prior messages commit.
        assert_eq!(next_prefix.messages(), messages.len() - 1);

        let reference = encoding.prepare_source(recipes, res.clone()).await.unwrap();
        assert_eq!(wire.identity, reference.identity);
        assert_eq!(
            collect_wire_items(wire.source.as_ref()).await,
            collect_wire_items(reference.source.as_ref()).await
        );
        for count in 0..=messages.len() {
            assert_eq!(
                wire.source.prefix_identity(count).await.unwrap(),
                reference.source.prefix_identity(count).await.unwrap(),
                "prefix_identity mismatch at count={count} step={step}"
            );
        }
        prefix = next_prefix;
    }

    // A subsequent text-only tool step closes the last image permanently into the prefix.
    messages.push(assistant_call("c4"));
    messages.push(Message::tool("c4", "read", ToolOutput::Text("ok".into())));
    let recipes = Arc::new(GeneratedMessages::new(&messages));
    let (next_prefix, wire) =
        ChatWirePrefix::prepare(&encoding, recipes.clone(), res.clone(), Some(prefix))
            .await
            .unwrap()
            .expect("trailing text tool step should commit all messages");
    assert_eq!(next_prefix.messages(), messages.len());
    let reference = encoding.prepare_source(recipes, res.clone()).await.unwrap();
    assert_eq!(wire.identity, reference.identity);
    assert_eq!(
        collect_wire_items(wire.source.as_ref()).await,
        collect_wire_items(reference.source.as_ref()).await
    );
}

#[tokio::test]
async fn chat_wire_prefix_bails_safely_on_adjacent_tool_messages_with_media() {
    let encoding = chat_encoding();
    let res = resources();
    let messages = vec![
        Message::System {
            content: "sys".into(),
            provider_options: None,
        },
        Message::user("go"),
        assistant_call("c1"),
        tool_image("c1", TINY_PNG_B64_A),
        Message::tool("c2", "read", ToolOutput::Text("second tool".into())),
        Message::Assistant {
            content: vec![AssistantPart::Text {
                text: "done".into(),
                provider_options: None,
            }],
            provider_options: None,
        },
    ];
    let recipes = Arc::new(GeneratedMessages::new(&messages));
    let result = ChatWirePrefix::prepare(&encoding, recipes, res, None)
        .await
        .unwrap();
    assert!(
        result.is_none(),
        "adjacent Tool messages with deferred media must bail out to full wire compilation"
    );
}
