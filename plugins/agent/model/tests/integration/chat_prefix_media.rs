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
        prompt_source::{
            WireSource,
            source::{RecipeSource, generated::GeneratedMessages},
        },
    },
};
use maka_model::{
    ChatWirePrefix, ModelPreparationResources, PreparationPolicy, ProviderAuth, ProviderConfig,
    ProviderKind, WireEncoding,
};
use serde_json::json;
use std::sync::Arc;

fn large_image_b64(tag: u8) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(96 * 1024);
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15 ^ u64::from(tag).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    for _ in 0..(24 * 1024) {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.push(TABLE[(state & 63) as usize] as char);
        out.push(TABLE[((state >> 6) & 63) as usize] as char);
        out.push(TABLE[((state >> 12) & 63) as usize] as char);
        out.push(TABLE[((state >> 18) & 63) as usize] as char);
    }
    out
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

fn chat_encoding() -> WireEncoding {
    let provider = ProviderConfig {
        remote: None,
        image_input: None,
        adapter: None,
        connection_id: None,
        capabilities: Default::default(),
        kind: ProviderKind::OpenaiChatCompletions,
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

async fn collect_wire_items(source: &dyn WireSource) -> (Vec<(usize, Vec<u8>)>, usize) {
    let mut cursor = source.open(0);
    let mut items = Vec::new();
    let mut current: Option<(usize, Vec<u8>, usize)> = None;
    let mut max_chunks = 0usize;
    while let Some(chunk) = cursor.next().await.unwrap() {
        if chunk.item_start {
            current = Some((chunk.message_index, Vec::new(), 0));
        }
        if let Some((_, bytes, chunks)) = current.as_mut() {
            bytes.extend_from_slice(&chunk.bytes);
            *chunks += 1;
        }
        if chunk.item_end {
            let (msg_idx, bytes, chunks) = current.take().unwrap();
            max_chunks = max_chunks.max(chunks);
            items.push((msg_idx, bytes));
        }
    }
    (items, max_chunks)
}

fn assistant_calls(ids: &[&str]) -> Message {
    Message::Assistant {
        content: ids
            .iter()
            .map(|id| AssistantPart::ToolCall {
                tool_call_id: (*id).into(),
                tool_name: "read".into(),
                input: ToolInput::Json(json!({"path": format!("{id}.png")})),
                provider_executed: None,
                provider_options: None,
            })
            .collect(),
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

async fn assert_wire_matches_reference(
    encoding: &WireEncoding,
    res: &ModelPreparationResources,
    recipes: Arc<GeneratedMessages>,
    wire: &maka_model::FrozenWire,
    label: &str,
) {
    let reference = encoding
        .prepare_source(recipes.clone(), res.clone())
        .await
        .unwrap();
    assert_eq!(
        wire.identity, reference.identity,
        "identity mismatch at {label}"
    );
    let (actual_items, max_chunks) = collect_wire_items(wire.source.as_ref()).await;
    let (ref_items, _) = collect_wire_items(reference.source.as_ref()).await;
    assert_eq!(actual_items, ref_items, "wire items mismatch at {label}");
    assert!(
        max_chunks > 1,
        "expected multi-slice image item at {label}, got max_chunks={max_chunks}"
    );
    for count in 0..=recipes.len() {
        assert_eq!(
            wire.source.prefix_identity(count).await.unwrap(),
            reference.source.prefix_identity(count).await.unwrap(),
            "prefix_identity mismatch at count={count} {label}"
        );
    }
}

#[tokio::test]
async fn chat_wire_prefix_reuses_committed_prefix_across_consecutive_tool_images() {
    let encoding = chat_encoding();
    let res = resources();
    let img_a = large_image_b64(1);
    let img_b = large_image_b64(2);
    let img_c = large_image_b64(3);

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
        collect_wire_items(wire.source.as_ref()).await.0,
        collect_wire_items(reference.source.as_ref()).await.0
    );

    // Three consecutive tool steps where every step ends with a multi-slice Tool image.
    for (step, img) in [("c1", &img_a), ("c2", &img_b), ("c3", &img_c)] {
        messages.push(assistant_calls(&[step]));
        messages.push(tool_image(step, img));

        let recipes = Arc::new(GeneratedMessages::new(&messages));
        let (next_prefix, wire) =
            ChatWirePrefix::prepare(&encoding, recipes.clone(), res.clone(), Some(prefix))
                .await
                .unwrap()
                .expect("consecutive tool-image step must retain and extend wire prefix");

        // Final Tool image stays in EphemeralTail while all prior messages permanently commit.
        assert_eq!(next_prefix.messages(), messages.len() - 1);
        assert_wire_matches_reference(&encoding, &res, recipes, &wire, step).await;
        prefix = next_prefix;
    }

    // A subsequent text-only tool step closes the last image permanently into the prefix.
    messages.push(assistant_calls(&["c4"]));
    messages.push(Message::tool("c4", "read", ToolOutput::Text("ok".into())));
    let recipes = Arc::new(GeneratedMessages::new(&messages));
    let (next_prefix, wire) =
        ChatWirePrefix::prepare(&encoding, recipes.clone(), res.clone(), Some(prefix))
            .await
            .unwrap()
            .expect("trailing text tool step should commit all messages");
    assert_eq!(next_prefix.messages(), messages.len());
    assert_wire_matches_reference(&encoding, &res, recipes, &wire, "c4-text").await;
}

#[tokio::test]
async fn chat_wire_prefix_reuses_committed_prefix_across_parallel_tool_images_and_mixed_results() {
    let encoding = chat_encoding();
    let res = resources();
    let img_a = large_image_b64(11);
    let img_b = large_image_b64(12);
    let img_c = large_image_b64(13);

    let mut messages = vec![
        Message::System {
            content: "sys".into(),
            provider_options: None,
        },
        Message::user("parallel read"),
    ];
    let recipes = Arc::new(GeneratedMessages::new(&messages));
    let (mut prefix, _) = ChatWirePrefix::prepare(&encoding, recipes, res.clone(), None)
        .await
        .unwrap()
        .expect("initial prefix");
    assert_eq!(prefix.messages(), 2);

    // Step 1: two parallel Tool calls that BOTH return multi-slice images.
    messages.push(assistant_calls(&["p1", "p2"]));
    messages.push(tool_image("p1", &img_a));
    messages.push(tool_image("p2", &img_b));
    let recipes = Arc::new(GeneratedMessages::new(&messages));
    let (next_prefix, wire) =
        ChatWirePrefix::prepare(&encoding, recipes.clone(), res.clone(), Some(prefix))
            .await
            .unwrap()
            .expect("parallel tool images must retain prefix via EphemeralTail");
    // Both trailing Tool messages stay in EphemeralTail; Assistant at index 2 is committed.
    assert_eq!(next_prefix.messages(), 3);
    assert_wire_matches_reference(&encoding, &res, recipes, &wire, "parallel-2-images").await;
    prefix = next_prefix;

    // Step 2: image Tool followed by text Tool — prior parallel pair must permanently commit!
    messages.push(assistant_calls(&["p3", "p4"]));
    messages.push(tool_image("p3", &img_c));
    messages.push(Message::tool(
        "p4",
        "read",
        ToolOutput::Text("text-after-image".into()),
    ));
    let recipes = Arc::new(GeneratedMessages::new(&messages));
    let (next_prefix, wire) =
        ChatWirePrefix::prepare(&encoding, recipes.clone(), res.clone(), Some(prefix))
            .await
            .unwrap()
            .expect("image-then-text parallel pair must retain prefix");
    // Indices 0..6 (including p1, p2, and Assistant([p3,p4])) are permanently committed;
    // indices 6..8 (p3 image + p4 text) stay in EphemeralTail until a non-Tool message follows.
    assert_eq!(next_prefix.messages(), 6);
    assert_wire_matches_reference(&encoding, &res, recipes, &wire, "image-then-text").await;
    prefix = next_prefix;

    // Step 3: text Tool followed by image Tool — text Tool commits permanently; only trailing image is ephemeral.
    messages.push(assistant_calls(&["p5", "p6"]));
    messages.push(Message::tool(
        "p5",
        "read",
        ToolOutput::Text("text-before-image".into()),
    ));
    messages.push(tool_image("p6", &img_a));
    let recipes = Arc::new(GeneratedMessages::new(&messages));
    let (next_prefix, wire) =
        ChatWirePrefix::prepare(&encoding, recipes.clone(), res.clone(), Some(prefix))
            .await
            .unwrap()
            .expect("text-then-image parallel pair must retain prefix");
    assert_eq!(next_prefix.messages(), 10);
    assert_wire_matches_reference(&encoding, &res, recipes, &wire, "text-then-image").await;
    prefix = next_prefix;

    // Step 4: trailing non-media turn commits everything permanently.
    messages.push(assistant_calls(&["p7"]));
    messages.push(Message::tool("p7", "read", ToolOutput::Text("done".into())));
    let recipes = Arc::new(GeneratedMessages::new(&messages));
    let (next_prefix, wire) =
        ChatWirePrefix::prepare(&encoding, recipes.clone(), res.clone(), Some(prefix))
            .await
            .unwrap()
            .expect("final text turn commits all messages");
    assert_eq!(next_prefix.messages(), messages.len());
    assert_wire_matches_reference(&encoding, &res, recipes, &wire, "final-commit").await;
}

#[tokio::test]
async fn chat_wire_prefix_commits_deferred_media_when_closed_by_tool_notification() {
    let encoding = chat_encoding();
    let res = resources();
    let img_a = large_image_b64(21);
    let img_b = large_image_b64(22);
    let img_c = large_image_b64(23);

    let mut messages = vec![
        Message::System {
            content: "sys".into(),
            provider_options: None,
        },
        Message::user("notification boundary"),
        assistant_calls(&["n1"]),
        tool_image("n1", &img_a),
    ];
    let recipes = Arc::new(GeneratedMessages::new(&messages));
    let (prefix, wire) = ChatWirePrefix::prepare(&encoding, recipes.clone(), res.clone(), None)
        .await
        .unwrap()
        .expect("initial image tool prefix");
    assert_eq!(prefix.messages(), 3);
    assert_wire_matches_reference(&encoding, &res, recipes, &wire, "before-notification").await;

    // A ToolResultKind::Notification message flushes deferred media and commits permanently.
    messages.push(Message::notification("bg-1", "background cell completed"));
    let recipes = Arc::new(GeneratedMessages::new(&messages));
    let (prefix, wire) =
        ChatWirePrefix::prepare(&encoding, recipes.clone(), res.clone(), Some(prefix))
            .await
            .unwrap()
            .expect("notification must commit flushed deferred media");
    assert_eq!(prefix.messages(), messages.len());
    assert_wire_matches_reference(&encoding, &res, recipes, &wire, "after-notification").await;

    // Interleaved image -> notification -> trailing image: first image + notification commit,
    // only the trailing image remains in EphemeralTail.
    messages.push(assistant_calls(&["n2", "n3"]));
    messages.push(tool_image("n2", &img_b));
    messages.push(Message::notification("bg-2", "mid-turn notice"));
    messages.push(tool_image("n3", &img_c));
    let recipes = Arc::new(GeneratedMessages::new(&messages));
    let (prefix, wire) =
        ChatWirePrefix::prepare(&encoding, recipes.clone(), res.clone(), Some(prefix))
            .await
            .unwrap()
            .expect("mid-turn notification commits prior image and retains trailing image");
    assert_eq!(prefix.messages(), messages.len() - 1);
    assert_wire_matches_reference(&encoding, &res, recipes, &wire, "interleaved-notification")
        .await;

    // Closing with another notification commits the trailing image permanently.
    messages.push(Message::notification("bg-3", "closing notice"));
    let recipes = Arc::new(GeneratedMessages::new(&messages));
    let (prefix, wire) =
        ChatWirePrefix::prepare(&encoding, recipes.clone(), res.clone(), Some(prefix))
            .await
            .unwrap()
            .expect("closing notification commits trailing image");
    assert_eq!(prefix.messages(), messages.len());
    assert_wire_matches_reference(&encoding, &res, recipes, &wire, "closing-notification").await;
}

#[tokio::test]
async fn chat_wire_ephemeral_tail_after_deferred_tool_image_does_not_drop_image_on_reuse() {
    let encoding = chat_encoding();
    let res = resources();
    let img_a = large_image_b64(11);

    // Step 1: Tool(image) leaves deferred media open; trailing notification is marked ephemeral
    // and flushes the deferred image during encoding. The cutoff must retain the earlier
    // open_deferred boundary so Tool(image) is not committed without its image.
    let step1_messages = vec![
        Message::System {
            content: "You are a visual inspector.".into(),
            provider_options: None,
        },
        Message::user("Inspect this screenshot."),
        assistant_calls(&["img1"]),
        tool_image("img1", &img_a),
        Message::notification("ephemeral-note", "transient tail notice"),
    ];
    let step1_recipes = Arc::new(GeneratedMessages::new(&step1_messages));
    let (prefix, step1_wire) = ChatWirePrefix::prepare_with_ephemeral_tail(
        &encoding,
        step1_recipes.clone(),
        res.clone(),
        None,
        1,
    )
    .await
    .unwrap()
    .expect("step 1 prefix should succeed");
    assert_wire_matches_reference(
        &encoding,
        &res,
        step1_recipes,
        &step1_wire,
        "step1-ephemeral",
    )
    .await;

    // Step 2: drop the ephemeral notification and reuse `prefix` with an assistant follow-up.
    // The reused wire output must stay identical to a cold encoding (image must not be lost).
    let step2_messages = vec![
        Message::System {
            content: "You are a visual inspector.".into(),
            provider_options: None,
        },
        Message::user("Inspect this screenshot."),
        assistant_calls(&["img1"]),
        tool_image("img1", &img_a),
        Message::Assistant {
            content: vec![AssistantPart::Text {
                text: "Looks good.".into(),
                provider_options: None,
            }],
            provider_options: None,
        },
    ];
    let step2_recipes = Arc::new(GeneratedMessages::new(&step2_messages));
    let (next_prefix, step2_wire) = ChatWirePrefix::prepare_with_ephemeral_tail(
        &encoding,
        step2_recipes.clone(),
        res.clone(),
        Some(prefix),
        0,
    )
    .await
    .unwrap()
    .expect("step 2 reuse should succeed");
    assert_eq!(next_prefix.reused_messages(), 3);
    assert_wire_matches_reference(&encoding, &res, step2_recipes, &step2_wire, "step2-reuse").await;
}

#[tokio::test]
async fn anthropic_ephemeral_tail_metadata_and_cursor_handle_transient_messages() {
    let provider = ProviderConfig {
        remote: None,
        image_input: None,
        adapter: None,
        connection_id: None,
        capabilities: Default::default(),
        kind: ProviderKind::Anthropic,
        model: "claude-fixture".into(),
        base_url: "http://127.0.0.1:1".into(),
        auth: ProviderAuth::ApiKey("test".into()),
        headers: Default::default(),
        network: Default::default(),
        body_overlay: None,
        request_compression: Default::default(),
        input_modalities: Default::default(),
        media_transport: Default::default(),
    };
    let encoding = WireEncoding::new(Language::EN, &provider, &json!({}), &[]).unwrap();
    let res = resources();

    let messages_with_transient = vec![
        Message::System {
            content: "You are a helpful assistant.".into(),
            provider_options: None,
        },
        Message::user("Review the pending deployment."),
        Message::user("[Transient step suffix]\n- pending_review: item-1"),
    ];
    let recipes = Arc::new(GeneratedMessages::new(&messages_with_transient));
    let (prefix, wire) = ChatWirePrefix::prepare_with_ephemeral_tail(
        &encoding,
        recipes.clone(),
        res.clone(),
        None,
        1,
    )
    .await
    .unwrap()
    .expect("anthropic prefix with ephemeral tail should succeed");
    assert_eq!(prefix.messages(), 2);

    // Wire identity and prefix identities match cold reference encoding.
    let reference = encoding
        .prepare_source(recipes.clone(), res.clone())
        .await
        .unwrap();
    assert_eq!(wire.identity, reference.identity);
    for count in 0..=recipes.len() {
        assert_eq!(
            wire.source.prefix_identity(count).await.unwrap(),
            reference.source.prefix_identity(count).await.unwrap(),
            "anthropic prefix_identity mismatch at count={count}"
        );
    }

    // AnthropicMetadata cursor must traverse the ephemeral tail without out-of-bounds panic.
    let mut meta_cursor = wire
        .source
        .open_metadata(0)
        .expect("anthropic metadata cursor");
    let mut meta_messages = Vec::new();
    while let Some(record) = meta_cursor.next().await.unwrap() {
        meta_messages.push(record.message_index);
    }
    assert!(
        meta_messages.contains(&2),
        "expected ephemeral message index 2 in AnthropicMetadata cursor, got {meta_messages:?}"
    );

    // Regular wire cursor must emit both payload and Anthropic metadata for the ephemeral item.
    let mut cursor = wire.source.open(0);
    let mut saw_ephemeral_metadata = false;
    let mut ephemeral_bytes = Vec::new();
    while let Some(chunk) = cursor.next().await.unwrap() {
        if chunk.message_index == 2 {
            if chunk.item_start && chunk.metadata.is_some() {
                saw_ephemeral_metadata = true;
            }
            ephemeral_bytes.extend_from_slice(&chunk.bytes);
        }
    }
    assert!(
        saw_ephemeral_metadata,
        "regular Anthropic cursor must attach metadata on ephemeral item_start"
    );
    assert!(
        String::from_utf8_lossy(&ephemeral_bytes).contains("pending_review"),
        "expected ephemeral tail payload on wire"
    );

    // Follow-up step without transient tail reuses the committed 2-message prefix.
    let continuation_messages = vec![
        Message::System {
            content: "You are a helpful assistant.".into(),
            provider_options: None,
        },
        Message::user("Review the pending deployment."),
        Message::Assistant {
            content: vec![AssistantPart::Text {
                text: "Checking status.".into(),
                provider_options: None,
            }],
            provider_options: None,
        },
    ];
    let cont_recipes = Arc::new(GeneratedMessages::new(&continuation_messages));
    let (next_prefix, _next_wire) =
        ChatWirePrefix::prepare_with_ephemeral_tail(&encoding, cont_recipes, res, Some(prefix), 0)
            .await
            .unwrap()
            .expect("continuation should reuse committed Anthropic prefix");
    assert_eq!(next_prefix.reused_messages(), 2);
    assert_eq!(next_prefix.messages(), 3);
}

#[tokio::test]
async fn openai_chat_ephemeral_tail_matches_reference_and_reuses_committed_prefix() {
    let encoding = chat_encoding();
    let res = resources();

    let messages_with_transient = vec![
        Message::System {
            content: "You are a helpful assistant.".into(),
            provider_options: None,
        },
        Message::user("Prepare release checklist."),
        Message::user("[Transient step suffix]\n- pending_review: item-1"),
    ];
    let recipes = Arc::new(GeneratedMessages::new(&messages_with_transient));
    let (prefix, wire) = ChatWirePrefix::prepare_with_ephemeral_tail(
        &encoding,
        recipes.clone(),
        res.clone(),
        None,
        1,
    )
    .await
    .unwrap()
    .expect("chat prefix with ephemeral tail should succeed");
    assert_eq!(prefix.messages(), 2);

    let reference = encoding
        .prepare_source(recipes.clone(), res.clone())
        .await
        .unwrap();
    assert_eq!(wire.identity, reference.identity);
    let (actual_items, _) = collect_wire_items(wire.source.as_ref()).await;
    let (ref_items, _) = collect_wire_items(reference.source.as_ref()).await;
    assert_eq!(actual_items, ref_items);
    for count in 0..=recipes.len() {
        assert_eq!(
            wire.source.prefix_identity(count).await.unwrap(),
            reference.source.prefix_identity(count).await.unwrap(),
            "chat prefix_identity mismatch at count={count}"
        );
    }

    // Subsequent step without the ephemeral tail reuses the 2 committed messages directly.
    let continuation = vec![
        Message::System {
            content: "You are a helpful assistant.".into(),
            provider_options: None,
        },
        Message::user("Prepare release checklist."),
        Message::Assistant {
            content: vec![AssistantPart::Text {
                text: "Checklist ready.".into(),
                provider_options: None,
            }],
            provider_options: None,
        },
    ];
    let cont_recipes = Arc::new(GeneratedMessages::new(&continuation));
    let (next_prefix, _next_wire) =
        ChatWirePrefix::prepare_with_ephemeral_tail(&encoding, cont_recipes, res, Some(prefix), 0)
            .await
            .unwrap()
            .expect("continuation should reuse committed chat prefix");
    assert_eq!(next_prefix.reused_messages(), 2);
    assert_eq!(next_prefix.messages(), 3);
}
