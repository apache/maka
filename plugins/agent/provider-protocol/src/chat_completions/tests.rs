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
use crate::output::{Event, Stop};
use serde_json::json;

#[test]
fn usage_preserves_reported_cache_reads_and_writes() {
    for (raw, read, write, uncached, reasoning, text) in [
        (
            json!({"prompt_tokens":100, "completion_tokens":10}),
            None,
            None,
            None,
            None,
            None,
        ),
        (
            json!({"prompt_tokens":100, "completion_tokens":10, "prompt_tokens_details":{"cached_tokens":0,"cache_write_tokens":80}, "completion_tokens_details":{"reasoning_tokens":0}}),
            Some(0),
            Some(80),
            Some(20),
            Some(0),
            Some(10),
        ),
        (
            json!({"prompt_tokens":100, "completion_tokens":10, "prompt_cache_hit_tokens":70, "completion_tokens_details":{"reasoning_tokens":4}}),
            Some(70),
            None,
            Some(30),
            Some(4),
            Some(6),
        ),
    ] {
        let usage = response::usage(&serde_json::to_vec(&raw).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!((usage.input, usage.output), (Some(100), Some(10)));
        assert_eq!(
            (
                usage.cache_read,
                usage.cache_write,
                usage.uncached_input,
                usage.reasoning,
                usage.text,
            ),
            (read, write, uncached, reasoning, text)
        );
    }
}

#[test]
fn content_filter_keeps_only_reported_counters_from_a_trailing_usage_chunk() {
    for (raw, output, reasoning) in [
        (json!({"prompt_tokens":31}), None, None),
        (
            json!({"prompt_tokens":31,"completion_tokens":0,"completion_tokens_details":{"reasoning_tokens":0}}),
            Some(0),
            Some(0),
        ),
    ] {
        let mut stream = Stream::new("vendor".into());
        let wire = format!(
            "data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"content_filter\"}}]}}\n\ndata: {{\"choices\":[],\"usage\":{raw}}}\n\ndata: [DONE]\n\n"
        );
        let mut id = || "id".into();
        stream.push(wire.as_bytes(), &mut id).unwrap();
        let events = stream.finish(&mut id).unwrap();
        let [Event::Finish(finish)] = events.as_slice() else {
            panic!("expected a terminal: {events:?}");
        };
        assert_eq!(finish.reason, Stop::ContentFilter);
        let usage = finish.usage.as_ref().unwrap();
        assert_eq!(
            (usage.input, usage.output, usage.reasoning),
            (Some(31), output, reasoning)
        );
    }
}

#[test]
fn done_stops_current_batch_and_finish_is_idempotent() {
    let wire = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"before\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"after\"}}]}\n\n"
    );
    let mut stream = Stream::new("vendor".into());
    let mut id = || "id".into();
    let events = stream.push(wire.as_bytes(), &mut id).unwrap();
    assert!(stream.terminal());
    let texts = events
        .iter()
        .filter_map(|v| {
            if let Event::TextDelta { text, .. } = v {
                Some(text.as_str())
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(texts, ["before"]);
    assert!(stream.push(wire.as_bytes(), &mut id).unwrap().is_empty());
    let finish = stream.finish(&mut id).unwrap();
    assert!(matches!(&finish[..],[Event::TextEnd{..},Event::Finish(v)] if v.reason==Stop::Stop));
    assert!(stream.finish(&mut id).unwrap().is_empty());
}
#[test]
fn fragment_boundaries_preserve_late_tool_names_and_reused_indices() {
    let records = [
        json!({"id":"response","choices":[{"delta":{"tool_calls":[{"index":1,"function":{"arguments":"{\"x\":"}}]}}]}),
        json!({"choices":[{"delta":{"tool_calls":[{"index":1,"id":"same","function":{"name":"first","arguments":"1}"}}]}}]}),
        json!({"choices":[{"delta":{"tool_calls":[{"index":1,"id":"same","function":{"name":"second","arguments":"{\"x\":2}"}}]},"finish_reason":"tool_calls"}]}),
    ];
    let wire = records
        .iter()
        .map(|r| format!("data: {r}\n\n"))
        .collect::<String>();
    let mut stream = Stream::new("vendor".into());
    let mut id = || "same".into();
    let mut events = vec![];
    for byte in wire.bytes() {
        events.extend(stream.push(&[byte], &mut id).unwrap());
    }
    events.extend(stream.finish(&mut id).unwrap());
    let calls = events
        .iter()
        .filter_map(|e| {
            if let Event::ToolCall(c) = e {
                Some((c.id.as_str(), c.name.as_str(), c.input.as_str()))
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(
        calls,
        [
            ("same", "first", "{\"x\":1}"),
            ("same-1", "second", "{\"x\":2}")
        ]
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Event::Response { .. }))
            .count(),
        1
    );
}
#[test]
fn invalid_frames_do_not_fabricate_successful_completion() {
    let mut stream = Stream::new("vendor".into()).with_raw_records(true);
    let mut id = || "id".into();
    let events = stream
        .push(
            b"data: {\"choices\":[{\"delta\":{\"role\":\"user\"}}]}\n\n",
            &mut id,
        )
        .unwrap();
    assert!(matches!(&events[..], [Event::Raw(_), Event::Error(_)]));
    assert!(
        matches!(&stream.finish(&mut id).unwrap()[..],[Event::Finish(v)] if v.reason==Stop::Error)
    );
    let mut stream = Stream::new("vendor".into());
    assert!(
        matches!(&stream.finish(&mut id).unwrap()[..],[Event::Error(_),Event::Finish(v)] if v.reason==Stop::Error)
    );
}

#[test]
fn complete_chat_annotations_anchor_visible_content_after_reasoning() {
    use crate::output::{CitationAnchor, Part, Source};
    let raw = json!({"choices":[{"finish_reason":"stop","message":{
        "role":"assistant","reasoning_content":"hidden","content":"🙂答案",
        "annotations":[{"type":"vendor_extension"},{"type":"url_citation","url_citation":{
            "url":"https://example.org/","title":"Example","start_index":1,"end_index":3}}]
    }}]});
    let result = generate(&serde_json::to_vec(&raw).unwrap(), "vendor", &mut || {
        "citation".into()
    })
    .unwrap();
    assert!(
        matches!(&result.parts[..], [Part::Text {..}, Part::Text {..},
        Part::Source {source:Source::Url{url,title:Some(title),..}, anchor:Some(CitationAnchor::Range{part:1,start:1,end:3})}
    ] if url=="https://example.org/" && title=="Example")
    );
}

#[test]
fn reported_chat_receipts_keep_the_original_id_and_leave_function_requests_local() {
    let reported = json!({"type":"function","id":"remote","execution":"server","function":{"name":"same","arguments":"{}"},"status":"in_progress"});
    let receipt = json!({"type":"function","id":"remote","function":{"name":"same","arguments":"{}"},"output":"ok"});
    let local = json!({"type":"function","id":"local","index":0,"function":{"name":"same","arguments":"{}"}});
    let chunks = [
        json!({"choices":[{"delta":{"tool_calls":[reported]}}]}),
        json!({"choices":[{"delta":{"executed_tools":[receipt,receipt,{"index":1,"type":"search","output":"no call ID"}],"tool_calls":[local]},"finish_reason":"tool_calls"}]}),
    ];
    let mut stream = Stream::new("test".into());
    let mut events = vec![];
    for chunk in chunks {
        events.extend(
            stream
                .push(format!("data: {chunk}\n\n").as_bytes(), &mut || {
                    "unused".into()
                })
                .unwrap(),
        );
    }
    events.extend(stream.finish(&mut || "unused".into()).unwrap());
    let calls: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::ToolCall(c) => Some((c.id.as_str(), c.name.as_str(), c.provider_executed)),
            _ => None,
        })
        .collect();
    assert_eq!(calls, [("remote", "same", true), ("local", "same", false)]);
    let results: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::ToolResult(r) => Some((&r.id, &r.value["output"])),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, "remote");
    assert_eq!(results[0].1, "ok");
    assert!(matches!(events.last(), Some(Event::Finish(f)) if f.reason==Stop::ToolCalls));

    let full = json!({"choices":[{"message":{"role":"assistant","tool_calls":[local],"executed_tools":[receipt,receipt]},"finish_reason":"tool_calls"}]});
    let result = generate(&serde_json::to_vec(&full).unwrap(), "test", &mut || {
        "unused".into()
    })
    .unwrap();
    assert!(
        matches!(&result.parts[..], [crate::output::Part::ToolCall(l), crate::output::Part::ToolCall(r), crate::output::Part::ToolResult(o)] if !l.provider_executed && r.provider_executed && r.id==o.id && o.id=="remote")
    );
}
