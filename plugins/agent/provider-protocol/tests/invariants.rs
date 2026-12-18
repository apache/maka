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

//! Protected Layer-1 protocol invariants for `maka-provider-protocol`.
//!
//! Verifies byte-boundary chunk-splitting invariance and prose-lane exclusivity across
//! SSE, OpenAI Responses SSE, Anthropic Messages, and OpenAI Chat Completions decoders.

use maka_provider_protocol::{
    anthropic, chat_completions,
    output::{Event, TextKind},
    responses, sse,
};
use proptest::prelude::*;
use serde_json::{Value, json};

fn split_by_cuts<'a>(bytes: &'a [u8], raw_cuts: &[u16]) -> Vec<&'a [u8]> {
    if bytes.is_empty() {
        return vec![&[]];
    }
    let mut cuts: Vec<usize> = raw_cuts
        .iter()
        .map(|cut| (*cut as usize) % (bytes.len() + 1))
        .collect();
    cuts.push(0);
    cuts.push(bytes.len());
    cuts.sort_unstable();
    cuts.dedup();
    cuts.windows(2).map(|w| &bytes[w[0]..w[1]]).collect()
}

fn line_ending(kind: u8) -> &'static str {
    match kind % 3 {
        0 => "\n",
        1 => "\r\n",
        _ => "\r",
    }
}

fn utf8_text_strategy() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop_oneof![
            Just("hello".to_string()),
            Just("世界🌍".to_string()),
            Just("line1\tquoted\"json\\ok".to_string()),
            Just("éàü🚀".to_string()),
            r"[a-zA-Z0-9 _.,:;!?\-]{0,24}",
        ],
        1..6,
    )
    .prop_map(|parts| parts.join(" "))
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn sse_decoder_is_invariant_to_arbitrary_chunk_boundaries(
        bom in any::<bool>(),
        records in prop::collection::vec(
            (
                prop::collection::vec(utf8_text_strategy(), 1..4),
                any::<bool>(),
                any::<u8>(),
            ),
            1..8,
        ),
        cuts in prop::collection::vec(any::<u16>(), 1..64),
    ) {
        let mut wire = Vec::new();
        if bom {
            wire.extend_from_slice(&[0xef, 0xbb, 0xbf]);
        }
        for (lines, with_comment, eol_kind) in &records {
            let eol = line_ending(*eol_kind);
            if *with_comment {
                wire.extend_from_slice(format!(": keepalive{eol}").as_bytes());
            }
            for line in lines {
                wire.extend_from_slice(format!("data: {line}{eol}").as_bytes());
            }
            wire.extend_from_slice(eol.as_bytes());
        }

        let mut single = sse::Decoder::default();
        let expected = single.push(&wire).expect("single-chunk SSE decode");

        let mut chunked = sse::Decoder::default();
        let mut actual = Vec::new();
        for chunk in split_by_cuts(&wire, &cuts) {
            actual.extend(chunked.push(chunk).expect("chunked SSE decode"));
        }

        let mut byte_by_byte = sse::Decoder::default();
        let mut by_byte = Vec::new();
        for &b in &wire {
            by_byte.extend(byte_by_byte.push(&[b]).expect("1-byte SSE decode"));
        }

        prop_assert_eq!(&actual, &expected);
        prop_assert_eq!(&by_byte, &expected);
        prop_assert_eq!(expected.len(), records.len());
    }

    #[test]
    fn responses_sse_is_invariant_to_arbitrary_chunk_boundaries(
        bom in any::<bool>(),
        texts in prop::collection::vec(utf8_text_strategy(), 1..8),
        eols in prop::collection::vec(any::<u8>(), 1..8),
        with_done in any::<bool>(),
    ) {
        let mut wire = Vec::new();
        if bom {
            wire.extend_from_slice(&[0xef, 0xbb, 0xbf]);
        }
        let mut expected_values: Vec<Value> = Vec::new();
        for (idx, text) in texts.iter().enumerate() {
            let eol = line_ending(eols[idx % eols.len()]);
            let payload = json!({
                "type": "response.output_text.delta",
                "sequence_number": idx,
                "delta": text,
            });
            expected_values.push(payload.clone());
            wire.extend_from_slice(format!("event: response.output_text.delta{eol}").as_bytes());
            wire.extend_from_slice(format!("data: {payload}{eol}{eol}").as_bytes());
        }
        if with_done {
            wire.extend_from_slice(b"data: [DONE]\r\n\r\n");
        }

        let mut decoder = responses::sse::Sse::default();
        let mut decoded = Vec::new();
        for &byte in &wire {
            if let Some(value) = decoder.push(byte).expect("responses SSE byte push") {
                decoded.push(value);
            }
        }
        prop_assert_eq!(decoded, expected_values);
    }

    #[test]
    fn anthropic_stream_is_invariant_to_chunk_boundaries(
        thinking_deltas in prop::collection::vec(utf8_text_strategy(), 0..4),
        text_deltas in prop::collection::vec(utf8_text_strategy(), 1..5),
        tool_arg_chunks in prop::collection::vec("[a-z0-9_]{1,8}", 1..4),
        eol_kind in any::<u8>(),
        cuts in prop::collection::vec(any::<u16>(), 1..64),
    ) {
        let eol = line_ending(eol_kind);
        let mut frames: Vec<Value> = vec![json!({
            "type": "message_start",
            "message": {
                "id": "msg_inv_1",
                "type": "message",
                "role": "assistant",
                "model": "claude-sonnet-4-5",
                "content": [],
                "stop_reason": null,
                "usage": { "input_tokens": 42, "output_tokens": 0 }
            }
        })];

        let mut next_block = 0usize;
        if !thinking_deltas.is_empty() {
            frames.push(json!({
                "type": "content_block_start",
                "index": next_block,
                "content_block": { "type": "thinking", "thinking": "" }
            }));
            for d in &thinking_deltas {
                frames.push(json!({
                    "type": "content_block_delta",
                    "index": next_block,
                    "delta": { "type": "thinking_delta", "thinking": d }
                }));
            }
            frames.push(json!({ "type": "content_block_stop", "index": next_block }));
            next_block += 1;
        }

        frames.push(json!({
            "type": "content_block_start",
            "index": next_block,
            "content_block": { "type": "text", "text": "" }
        }));
        for d in &text_deltas {
            frames.push(json!({
                "type": "content_block_delta",
                "index": next_block,
                "delta": { "type": "text_delta", "text": d }
            }));
        }
        frames.push(json!({ "type": "content_block_stop", "index": next_block }));
        next_block += 1;

        let tool_json = json!({ "key": tool_arg_chunks.join("-") }).to_string();
        frames.push(json!({
            "type": "content_block_start",
            "index": next_block,
            "content_block": { "type": "tool_use", "id": "toolu_1", "name": "Read", "input": {} }
        }));
        for piece in tool_json.as_bytes().chunks(5) {
            let s = String::from_utf8_lossy(piece);
            frames.push(json!({
                "type": "content_block_delta",
                "index": next_block,
                "delta": { "type": "input_json_delta", "partial_json": s }
            }));
        }
        frames.push(json!({ "type": "content_block_stop", "index": next_block }));
        frames.push(json!({
            "type": "message_delta",
            "delta": { "stop_reason": "tool_use" },
            "usage": { "output_tokens": 17 }
        }));
        frames.push(json!({ "type": "message_stop" }));

        let mut wire = Vec::new();
        for frame in &frames {
            wire.extend_from_slice(format!("data: {frame}{eol}{eol}").as_bytes());
        }

        let decode_chunks = |chunks: &[&[u8]]| -> Vec<Event> {
            let mut stream = anthropic::stream::Stream::new(anthropic::response::Options::default());
            let mut seq = 0u64;
            let mut next_id = || {
                seq += 1;
                format!("id-{seq}")
            };
            let mut events = Vec::new();
            for chunk in chunks {
                events.extend(stream.push(chunk, &mut next_id, |_| {}).expect("anthropic push"));
            }
            events.extend(stream.finish());
            events
        };

        let single = decode_chunks(&[&wire]);
        let chunks = split_by_cuts(&wire, &cuts);
        let chunked = decode_chunks(&chunks);

        prop_assert_eq!(format!("{chunked:?}"), format!("{single:?}"));

        // Every opened text/reasoning block must be closed before stream finish.
        let mut open_blocks: Vec<String> = Vec::new();
        for event in &chunked {
            match event {
                Event::TextStart { id, .. } => open_blocks.push(id.clone()),
                Event::TextEnd { id, .. } => {
                    let pos = open_blocks.iter().position(|x| x == id);
                    prop_assert!(pos.is_some(), "TextEnd without matching TextStart: {id}");
                    open_blocks.remove(pos.unwrap());
                }
                _ => {}
            }
        }
        prop_assert!(open_blocks.is_empty(), "Unclosed text blocks: {open_blocks:?}");
    }

    #[test]
    fn chat_completions_stream_is_invariant_to_chunks_and_prose_lane_exclusive(
        steps in prop::collection::vec(
            prop_oneof![
                utf8_text_strategy().prop_map(|s| (0u8, s)),
                utf8_text_strategy().prop_map(|s| (1u8, s)),
                "[a-z0-9]{1,8}".prop_map(|s| (2u8, s)),
            ],
            1..10,
        ),
        eol_kind in any::<u8>(),
        cuts in prop::collection::vec(any::<u16>(), 1..64),
    ) {
        let eol = line_ending(eol_kind);
        let mut wire = Vec::new();
        let mut tool_started = false;
        for (kind, payload) in &steps {
            let delta = match kind {
                0 => json!({ "reasoning_content": payload }),
                1 => json!({ "content": payload }),
                _ => {
                    if !tool_started {
                        tool_started = true;
                        json!({
                            "tool_calls": [{
                                "index": 0,
                                "id": "call_inv_1",
                                "type": "function",
                                "function": { "name": "Read", "arguments": format!("{{\"k\":\"{payload}") }
                            }]
                        })
                    } else {
                        json!({
                            "tool_calls": [{
                                "index": 0,
                                "function": { "arguments": payload }
                            }]
                        })
                    }
                }
            };
            let chunk = json!({
                "id": "chatcmpl-inv",
                "object": "chat.completion.chunk",
                "created": 1_700_000_000,
                "model": "gpt-4.1",
                "choices": [{ "index": 0, "delta": delta, "finish_reason": null }]
            });
            wire.extend_from_slice(format!("data: {chunk}{eol}{eol}").as_bytes());
        }
        if tool_started {
            let close = json!({
                "id": "chatcmpl-inv",
                "object": "chat.completion.chunk",
                "created": 1_700_000_000,
                "model": "gpt-4.1",
                "choices": [{
                    "index": 0,
                    "delta": { "tool_calls": [{ "index": 0, "function": { "arguments": "\"}" } }] },
                    "finish_reason": "tool_calls"
                }]
            });
            wire.extend_from_slice(format!("data: {close}{eol}{eol}").as_bytes());
        } else {
            let close = json!({
                "id": "chatcmpl-inv",
                "object": "chat.completion.chunk",
                "created": 1_700_000_000,
                "model": "gpt-4.1",
                "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }]
            });
            wire.extend_from_slice(format!("data: {close}{eol}{eol}").as_bytes());
        }
        wire.extend_from_slice(format!("data: [DONE]{eol}{eol}").as_bytes());

        let decode = |chunks: &[&[u8]]| -> Vec<Event> {
            let mut stream = chat_completions::Stream::new("openai".into());
            let mut seq = 0u64;
            let mut gen_id = || {
                seq += 1;
                format!("gen-{seq}")
            };
            let mut out = Vec::new();
            for chunk in chunks {
                out.extend(stream.push(chunk, &mut gen_id).expect("chat push"));
            }
            out.extend(stream.finish(&mut gen_id).expect("chat finish"));
            out
        };

        let single = decode(&[&wire]);
        let chunks = split_by_cuts(&wire, &cuts);
        let chunked = decode(&chunks);

        prop_assert_eq!(format!("{chunked:?}"), format!("{single:?}"));

        // Prose-lane mutual exclusion: at most one TextKind active at any instant, and closed at end.
        let mut active: Option<(String, TextKind)> = None;
        for event in &chunked {
            match event {
                Event::TextStart { id, kind, .. } => {
                    prop_assert!(
                        active.is_none(),
                        "Prose lane violation: opened {kind:?} ({id}) while {active:?} was still open"
                    );
                    active = Some((id.clone(), *kind));
                }
                Event::TextDelta { id, kind, .. } => {
                    prop_assert_eq!(
                        active.as_ref().map(|(aid, ak)| (aid.as_str(), *ak)),
                        Some((id.as_str(), *kind))
                    );
                }
                Event::TextEnd { id, kind, .. } => {
                    prop_assert_eq!(
                        active.as_ref().map(|(aid, ak)| (aid.as_str(), *ak)),
                        Some((id.as_str(), *kind))
                    );
                    active = None;
                }
                _ => {}
            }
        }
        prop_assert!(active.is_none(), "Unclosed prose lane at stream end: {active:?}");
    }

    #[test]
    fn responses_decoder_strips_pua_citations_and_preserves_usage_across_splits(
        prefix in "[A-Za-z0-9 ]{0,20}",
        suffix in "[A-Za-z0-9 ]{0,20}",
        in_tokens in 1u64..50_000u64,
        out_tokens in 1u64..10_000u64,
        split_at in 1usize..16usize,
    ) {
        let full = format!("{prefix}\u{E200}cite\u{E202}turn0search0\u{E201}{suffix}");
        let run = |chunk_size: usize| {
            let chars: Vec<char> = full.chars().collect();
            let mut decoder =
                responses::decode::Decoder::new(responses::ReasoningMode::Encrypted, None);
            let mut emitted = String::new();
            let mut saw_usage = None;

            for f in [
                json!({
                    "type": "response.created",
                    "response": { "id": "resp_inv_1", "model": "gpt-4.1", "created_at": 1700000000 }
                }),
                json!({
                    "type": "response.output_item.added",
                    "item": { "id": "msg_1", "type": "message", "role": "assistant", "content": [] }
                }),
            ] {
                for ev in decoder.push(f).expect("push head") {
                    if let responses::Event::PartDelta { text, .. } = ev {
                        emitted.push_str(&text);
                    }
                }
            }
            for chunk in chars.chunks(chunk_size.max(1)) {
                let delta: String = chunk.iter().collect();
                for ev in decoder
                    .push(json!({
                        "type": "response.output_text.delta",
                        "item_id": "msg_1",
                        "delta": delta,
                    }))
                    .expect("push delta")
                {
                    if let responses::Event::PartDelta { text, .. } = ev {
                        emitted.push_str(&text);
                    }
                }
            }
            for ev in decoder
                .push(json!({
                    "type": "response.output_item.done",
                    "item": {
                        "id": "msg_1",
                        "type": "message",
                        "role": "assistant",
                        "content": [{ "type": "output_text", "text": full }]
                    }
                }))
                .expect("push done")
            {
                if let responses::Event::PartDelta { text, .. } = ev {
                    emitted.push_str(&text);
                }
            }
            decoder
                .push_with_terminal_usage(
                    json!({
                        "type": "response.completed",
                        "response": {
                            "id": "resp_inv_1",
                            "status": "completed",
                            "usage": {
                                "input_tokens": in_tokens,
                                "output_tokens": out_tokens,
                                "total_tokens": in_tokens + out_tokens
                            }
                        }
                    }),
                    |u| saw_usage = Some(u.clone()),
                )
                .expect("push completed");
            decoder.end().expect("stream cleanly finished");
            (emitted, saw_usage.expect("terminal usage must be observed"))
        };

        let (batch_emitted, batch_usage) = run(usize::MAX);
        let (split_emitted, split_usage) = run(split_at);

        prop_assert_eq!(&split_emitted, &batch_emitted);
        prop_assert!(!split_emitted.chars().any(|c| ('\u{E200}'..='\u{E204}').contains(&c)), "PUA marker leaked: {split_emitted:?}");
        prop_assert!(!split_emitted.contains("turn0search0"), "citation payload leaked: {split_emitted:?}");
        prop_assert_eq!(split_usage.input, Some(in_tokens));
        prop_assert_eq!(split_usage.output, Some(out_tokens));
        prop_assert_eq!(batch_usage.input, Some(in_tokens));
        prop_assert_eq!(batch_usage.output, Some(out_tokens));
    }
}
