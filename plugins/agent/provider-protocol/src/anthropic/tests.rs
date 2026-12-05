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
use serde_json::json;

#[test]
fn mcp_replay_preserves_opaque_results_without_unsupported_warnings() {
    use super::prompt::{PreparedPrompt, PromptOptions};
    use crate::input::{AssistantPart, Message, ToolCall, ToolOutput, ToolResult, ToolValue};
    use std::collections::BTreeMap;

    for is_error in [false, true] {
        // A hosted-tool spelling must not reinterpret an MCP server's payload.
        let payload = json!({"errorCode":"opaque", "content":[{"type":"text","text":"answer"}]});
        let messages = [Message::Assistant {
            parts: vec![
                AssistantPart::ToolCall(ToolCall {
                    id: "remote-1".into(),
                    name: "web_search".into(),
                    input: json!({"q":"native"}),
                    provider_executed: true,
                    extensions: Some(BTreeMap::from([(
                        "anthropic".into(),
                        json!({"type":"mcp-tool-use","serverName":"research"}),
                    )])),
                }),
                AssistantPart::ToolResult(ToolResult {
                    id: "remote-1".into(),
                    name: "web_search".into(),
                    output: ToolOutput {
                        value: if is_error {
                            ToolValue::ErrorJson(payload.clone())
                        } else {
                            ToolValue::Json(payload.clone())
                        },
                        extensions: None,
                    },
                    extensions: None,
                }),
            ],
            extensions: None,
        }];
        let names = BTreeMap::new();
        let mut cache = CacheBudget::default();
        let prompt = PreparedPrompt::encode(
            &messages,
            PromptOptions {
                send_reasoning: true,
                cache_namespace: "anthropic",
                tool_names: &names,
                toolsets: &names,
            },
            &mut cache,
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(&prompt).unwrap(),
            json!({"messages":[{
                "role":"assistant","content":[
                    {"type":"mcp_tool_use","id":"remote-1","name":"web_search","input":{"q":"native"},"server_name":"research"},
                    {"type":"mcp_tool_result","tool_use_id":"remote-1","content":payload,"is_error":is_error}
                ]
            }]})
        );
        assert!(prompt.warnings.is_empty());
        assert!(cache.warnings().is_empty());
    }
}

#[test]
fn fallback_usage_excludes_the_failed_primary_and_advisor() {
    let usage: Usage = serde_json::from_value(json!({
        "input_tokens":80,"output_tokens":11,"cache_read_input_tokens":4,
        "cache_creation_input_tokens":2,"output_tokens_details":{"thinking_tokens":3},
        "iterations":[
            {"type":"message","input_tokens":900,"output_tokens":0},
            {"type":"fallback_message","input_tokens":80,"output_tokens":11},
            {"type":"advisor_message","input_tokens":50,"output_tokens":5}
        ]
    }))
    .unwrap();
    assert_eq!(
        usage.totals().unwrap(),
        TokenCounts {
            input: 86,
            uncached_input: 80,
            cache_read: 4,
            cache_write: 2,
            output: 11,
            reasoning: Some(3)
        }
    );
}

#[test]
fn response_sources_follow_documents_and_search_results_without_losing_citations() {
    use crate::output::{Part, Source, Stop};
    let raw = json!({"type":"message","id":"reply-1","model":"model-1","usage":{"input_tokens":7,"output_tokens":2},"stop_reason":"end_turn","content":[
        {"type":"web_fetch_tool_result","tool_use_id":"fetch-1","content":{"type":"web_fetch_result","url":"https://example.org/document","retrieved_at":null,"content":{"type":"document","title":null,"source":{"type":"text","media_type":"text/plain","data":"evidence"}}}},
        {"type":"text","text":"answer","citations":[
            {"type":"char_location","cited_text":"evidence","document_index":0,"document_title":null,"start_char_index":0,"end_char_index":8},
            {"type":"web_search_result_location","cited_text":"answer","url":"https://example.org/search","title":null,"encrypted_index":"citation-1"}
        ]},
        {"type":"web_search_tool_result","tool_use_id":"search-1","content":[{"type":"web_search_result","url":"https://example.org/search","title":null,"encrypted_content":"opaque"}]}
    ]});
    let mut ids = 0;
    let decoded = response::decode(
        raw.to_string().as_bytes(),
        response::Options::default(),
        &mut || {
            ids += 1;
            format!("source-{ids}")
        },
    )
    .unwrap();
    assert_eq!(decoded.finish.reason, Stop::Stop);
    assert_eq!(ids, 3);
    let Part::Text { citations, .. } = &decoded.parts[1] else {
        panic!("text after fetched result")
    };
    assert_eq!(
        citations.len(),
        2,
        "text attachments survive source projection"
    );
    assert!(
        matches!(&citations[0].source, Source::Document { id, title, .. } if id == "0" && title == "https://example.org/document")
    );
    assert!(
        matches!(&decoded.parts[2], Part::Source { source: Source::Document { id, .. }, anchor: Some(crate::output::CitationAnchor::BlockEnd { part: 1 }) } if id == "source-1")
    );
    assert!(
        matches!(&decoded.parts[3], Part::Source { source: Source::Url { id, .. }, anchor: Some(crate::output::CitationAnchor::BlockEnd { part: 1 }) } if id == "source-2")
    );
    assert!(
        matches!(&decoded.parts[5], Part::Source { source: Source::Url { id, .. }, anchor: None } if id == "source-3")
    );
}

#[test]
fn stream_eof_reuses_only_completed_accounting_and_spliced_messages_latch() {
    use crate::output::{Event, Stop};
    fn feed(stream: &mut stream::Stream, value: serde_json::Value) -> Vec<Event> {
        stream.value(value, &mut || "unused".into())
    }
    let mut stream = stream::Stream::new(response::Options::default());
    feed(
        &mut stream,
        json!({"type":"message_start","message":{"id":"one","usage":{"input_tokens":3}}}),
    );
    feed(
        &mut stream,
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":4}}),
    );
    feed(&mut stream, json!({"type":"message_stop"}));
    feed(
        &mut stream,
        json!({"type":"message_start","message":{"id":"two","usage":{"input_tokens":99}}}),
    );
    feed(
        &mut stream,
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
    );
    feed(
        &mut stream,
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"partial"}}),
    );
    let events = stream.finish();
    let [Event::Finish(finish)] = events.as_slice() else {
        panic!("interrupted finish")
    };
    assert_eq!(finish.reason, Stop::Interrupted);
    assert_eq!(finish.usage.as_ref().unwrap().input, Some(3));
    assert_eq!(finish.usage.as_ref().unwrap().output, Some(4));
    assert!(stream.finish().is_empty());

    let mut stream = stream::Stream::new(response::Options::default());
    let start = json!({"type":"message_start","message":{"id":"one","usage":{"input_tokens":3}}});
    feed(&mut stream, start.clone());
    assert!(
        feed(&mut stream, start).is_empty(),
        "duplicate start is idempotent"
    );
    let events = feed(
        &mut stream,
        json!({"type":"message_start","message":{"id":"other","usage":{"input_tokens":7}}}),
    );
    assert!(matches!(
        events.as_slice(),
        [Event::Error(Error::InvalidResponse { .. })]
    ));
    assert!(feed(&mut stream, json!({"type":"message_stop"})).is_empty());
    assert!(stream.finish().is_empty());
}

#[test]
fn a_stop_at_a_full_context_window_is_a_provider_error() {
    use crate::output::Event;
    let mut stream = stream::Stream::new(response::Options::default());
    let mut events = vec![];
    for record in [
        json!({"type":"message_start","message":{"id":"reply","usage":{"input_tokens":4}}}),
        json!({"type":"message_delta","delta":{"stop_reason":"model_context_window_exceeded"},"usage":{"output_tokens":6}}),
        json!({"type":"message_stop"}),
    ] {
        events.extend(stream.value(record, &mut || "unused".into()));
    }
    assert!(
        matches!(events.as_slice(), [.., Event::ProviderError { error, usage: Some(usage) }] if error.kind.as_deref() == Some("model_context_window_exceeded") && usage.input == Some(4) && usage.output == Some(6) && usage.cache_write.is_none()),
        "{events:?}"
    );
    assert!(
        !events.iter().any(|event| matches!(event, Event::Finish(_))),
        "{events:?}"
    );
}

#[test]
fn a_refusal_reports_only_counters_from_its_own_message() {
    use crate::output::{Event, Stop};
    let mut stream = stream::Stream::new(response::Options::default());
    for record in [
        json!({"type":"message_start","message":{"id":"earlier","usage":{"input_tokens":3,"cache_creation_input_tokens":2}}}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":7,"output_tokens_details":{"thinking_tokens":5}}}),
        json!({"type":"message_stop"}),
        json!({"type":"message_start","message":{"id":"refused","stop_reason":"refusal","usage":{"input_tokens":11,"cache_read_input_tokens":0}}}),
    ] {
        stream.value(record, &mut || "unused".into());
    }
    let events = stream.value(json!({"type":"message_stop"}), &mut || "unused".into());
    let [Event::Finish(finish)] = events.as_slice() else {
        panic!("{events:?}");
    };
    assert_eq!(finish.reason, Stop::ContentFilter);
    let usage = finish.usage.as_ref().unwrap();
    assert_eq!((usage.input, usage.cache_read), (Some(11), Some(0)));
    assert_eq!(
        (usage.output, usage.reasoning, usage.cache_write),
        (None, None, None)
    );
}

#[test]
fn web_citations_belong_to_their_text_block_even_with_search_results() {
    use crate::output::{CitationAnchor, Event, Source};
    let mut stream = stream::Stream::new(response::Options::default());
    let mut events = vec![];
    let citation = json!({"type":"web_search_result_location","cited_text":"source quote","url":"https://example.org/","title":"Example","encrypted_index":"x"});
    let records = [
        json!({"type":"message_start","message":{"id":"reply","usage":{"input_tokens":1}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"web_search_tool_result","tool_use_id":"search","content":[{"type":"web_search_result","url":"https://example.org/","title":"Example","encrypted_content":"opaque"}]}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"first"}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"citations_delta","citation":citation}}),
        json!({"type":"content_block_stop","index":1}),
        json!({"type":"content_block_start","index":2,"content_block":{"type":"text","text":"second","citations":[citation]}}),
        json!({"type":"content_block_stop","index":2}),
    ];
    for record in records {
        events.extend(stream.value(record, &mut || "source".into()));
    }
    let anchors = events
        .into_iter()
        .filter_map(|event| match event {
            Event::Source {
                source: Source::Url { url, .. },
                anchor,
            } if url == "https://example.org/" => Some(anchor),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        anchors,
        vec![
            None,
            Some(CitationAnchor::BlockEnd { part: "1".into() }),
            Some(CitationAnchor::BlockEnd { part: "2".into() })
        ]
    );
}

#[test]
fn opaque_result_requires_the_id_of_a_server_call() {
    use crate::output::Event;
    let server = json!({"type":"server_tool_use","id":"r","name":"same","input":{"v":1}});
    let local = json!({"type":"tool_use","id":"l","name":"same","input":{}});
    let result = json!({"type":"vendor_lookup_tool_result","tool_use_id":"r","content":{"v":2},"is_error":false});
    let mut decoder = stream::Stream::new(Default::default());
    let events=decoder.value(json!({"type":"message_start","message":{"id":"m","usage":{"input_tokens":1},"content":[server,local,result]}}), &mut || "unused".into());
    let calls: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::ToolCall(c) => Some((c.id.as_str(), c.name.as_str(), c.provider_executed)),
            _ => None,
        })
        .collect();
    assert_eq!(calls, [("r", "same", true), ("l", "same", false)]);
    assert!(events.iter().any(|e|matches!(e,Event::ToolResult(r) if r.id=="r" && r.name=="same" && r.value==json!({"v":2}))));
    let mut mismatched = result;
    mismatched["tool_use_id"] = json!("l");
    assert!(matches!(
        &decoder.value(
            json!({"type":"content_block_start","index":3,"content_block":mismatched}),
            &mut || "unused".into()
        )[..],
        [Event::Error(_)]
    ));
}

#[test]
fn normal_completion_keeps_unreported_cache_write_as_none() {
    for (usage, cache_read, cache_write) in [
        (json!({"input_tokens":40,"output_tokens":10}), None, None),
        (
            json!({"input_tokens":40,"output_tokens":10,"cache_read_input_tokens":15,"cache_creation_input_tokens":0}),
            Some(15),
            Some(0),
        ),
        (
            json!({"input_tokens":40,"output_tokens":10,"cache_creation_input_tokens":25}),
            None,
            Some(25),
        ),
    ] {
        let raw = json!({"type":"message","id":"m","model":"m","usage":usage,"stop_reason":"end_turn","content":[]});
        let decoded = response::decode(
            raw.to_string().as_bytes(),
            response::Options::default(),
            &mut || "unused".into(),
        )
        .unwrap();
        let usage = decoded.finish.usage.unwrap();
        assert_eq!(
            (usage.cache_read, usage.cache_write),
            (cache_read, cache_write)
        );
    }
}
