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

use maka_agent_facts::input::{QuoteRef, render_quotes, validate_quotes};
use maka_agent_facts::language::Language;
use serde_json::{Value, json};
use uuid::Uuid;

fn transcript() -> QuoteRef {
    let body = "甲🌱甲🌱";
    let annotations = [3, 10, 3].map(|start| {
        json!({
            "id": Uuid::new_v4(), "start": start, "end": start+4,
            "excerpt": "🌱", "comment": format!("{start} </item> & <user_comment>")
        })
    });
    serde_json::from_value(json!({
        "text": "summary only",
        "note": "review </user_comment>",
        "transcript": {
            "id": Uuid::new_v4(),
            "source": {"sessionId":"A", "sessionName":"</forwarded_transcript>",
                "capturedAt":123,"truncated":false},
            "items": [{
                "role":"assistant","text":body, "totalBytes":body.len(),"through":17,
                "position":{"kind":"live", "sequence":12,"itemIndex":0,"fact":Uuid::new_v4()},
                "annotations":annotations
            }]
        }
    }))
    .unwrap()
}

#[test]
fn only_incomplete_bodies_offer_source_reads_and_annotations_survive_every_utf8_prefix() {
    let quote = transcript();
    let item = &quote.transcript.as_ref().unwrap().items[0];
    for end in (1..=item.text.len()).filter(|&end| item.text.is_char_boundary(end)) {
        let mut partial = quote.clone();
        let card = partial.transcript.as_mut().unwrap();
        let truncated = end != item.text.len();
        card.source.truncated = truncated;
        card.items[0].text.truncate(end);
        let quotes = [partial];
        validate_quotes(&quotes).unwrap();
        let encoded = serde_json::to_vec(&quotes).unwrap();
        let saved: Vec<QuoteRef> = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(saved, quotes);
        let output = render_quotes(&saved, Language::EN).unwrap();
        assert!(!output.contains("summary only"));
        for tag in ["</item>", "</forwarded_transcript>", "</user_comment>"] {
            assert_eq!(output.matches(tag).count(), 1);
        }
        let (_, rest) = output.split_once("<item>").unwrap();
        let rendered: Value = serde_json::from_str(rest.split_once("</item>").unwrap().0).unwrap();
        assert_eq!(rendered["text"], &item.text[..end]);
        assert_eq!(rendered["annotations"], json!(item.annotations));
        if truncated {
            assert_eq!(
                rendered["SessionRead"],
                json!({
                    "sessionId":"A", "view":"source",
                    "row":{"position":item.position,"through":17,"field":"body"}
                })
            );
        } else {
            assert!(rendered.get("SessionRead").is_none());
        }
    }
}

#[test]
fn transcript_identity_ranges_and_limits_are_checked_across_the_whole_draft() {
    let quote = transcript();
    assert!(validate_quotes(&[quote.clone(), quote.clone()]).is_err());
    assert!(validate_quotes(&[quote, transcript()]).is_ok());
    let mut invalid = transcript();
    let item = &mut invalid.transcript.as_mut().unwrap().items[0];
    item.annotations[0].start += 1;
    item.annotations[0].end += 1;
    assert!(validate_quotes(&[invalid]).is_err());

    let mut card = transcript();
    let items = &mut card.transcript.as_mut().unwrap().items;
    items.resize(16, items[0].clone());
    validate_quotes(std::slice::from_ref(&card)).unwrap();
    assert!(validate_quotes(&[card, transcript()]).is_err());
    let mut large = transcript();
    let item = &mut large.transcript.as_mut().unwrap().items[0];
    item.text.push_str(&"a".repeat(65536 - item.text.len()));
    item.total_bytes = item.text.len() as u64;
    validate_quotes(std::slice::from_ref(&large)).unwrap();
    assert!(validate_quotes(&[large, transcript()]).is_err());
}
