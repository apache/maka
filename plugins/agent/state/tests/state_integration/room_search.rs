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
    durable::{RunOwner, UnixMillis},
    input::MessageInput,
    room::RoomAuthor,
};
use maka_agent_state::room::{Post, RoomStore};
use maka_event_log::{
    RootStore,
    root::{RootNamespaces, RootOwner},
};
use serde_json::json;
use std::sync::Arc;
use tempfile::tempdir;
use uuid::Uuid;

async fn open_room_store(base: &std::path::Path) -> (Arc<RootStore>, RoomStore) {
    let ns = RootNamespaces {
        ownership: base.join("owners"),
        control: base.join("control"),
    };
    let owner = Arc::new(RootOwner::create(&base.join("root"), &ns).unwrap());
    let catalog: Vec<_> = maka_event_log::ROOT_MIGRATIONS
        .iter()
        .chain(maka_agent_state::MIGRATIONS)
        .copied()
        .collect();
    let root = Arc::new(RootStore::open(owner, &catalog).await.unwrap());
    let data = root.data_writer().unwrap();
    let run_owner: RunOwner =
        serde_json::from_value(json!({"deployment": Uuid::new_v4(), "namespace": []})).unwrap();
    let rooms = RoomStore::new(data, run_owner);
    (root, rooms)
}

#[tokio::test]
async fn room_search_paginates_older_matches_for_fts_and_short_queries() {
    let dir = tempdir().unwrap();
    let (root, rooms) = open_room_store(dir.path()).await;
    let session_id = "room-search-pagination";
    root.create_session(
        session_id,
        "fp-room-search-pagination",
        &json!({ "title": "Room Search Pagination", "labels": [], "pinned": false }),
        1000,
    )
    .await
    .unwrap();

    let writer = root.data_writer().unwrap();
    writer
        .write(rooms.create_statement(session_id.to_owned()))
        .await
        .unwrap();

    // 80 messages: 25 newest matching messages (seq 56..=80) plus one older hit at seq 5.
    for seq in 1u64..=80 {
        let is_hit = seq == 5 || seq >= 56;
        let text = if is_hit {
            format!("msg {seq} needle ox ΝΑ payload")
        } else {
            format!("msg {seq} unrelated chatter")
        };
        writer
            .write(rooms.post_statement(Post {
                session: session_id.to_owned(),
                id: format!("m-{seq}"),
                at: UnixMillis(1000 + seq as i64),
                author: RoomAuthor::Human,
                content: MessageInput {
                    preparation: Vec::new(),
                    text,
                    display_text: None,
                    attachments: None,
                    quotes: None,
                    directory_references: None,
                    inline_references: None,
                    stage_context: None,
                    turn_recommendations: None,
                },
                reply_to: None,
                mentions: Vec::new(),
                deliveries: Vec::new(),
                published_evidence: Vec::new(),
            }))
            .await
            .unwrap();
    }

    // Verify FTS (>= 3 chars), ASCII short-query, and non-ASCII case-folded short-query pagination.
    for query in ["needle", "ox", "να"] {
        let page1 = rooms
            .search(session_id, query.to_owned(), 25, None)
            .await
            .unwrap();
        assert_eq!(page1.items.len(), 25, "query={query}");
        assert_eq!(page1.items[0].message.sequence, 80, "query={query}");
        assert_eq!(page1.items[24].message.sequence, 56, "query={query}");
        assert_eq!(page1.next_before_sequence, Some(56), "query={query}");

        let page2 = rooms
            .search(session_id, query.to_owned(), 25, page1.next_before_sequence)
            .await
            .unwrap();
        assert_eq!(page2.items.len(), 1, "query={query}");
        assert_eq!(page2.items[0].message.sequence, 5, "query={query}");
        assert_eq!(page2.items[0].message.id, "m-5", "query={query}");
        assert_eq!(page2.next_before_sequence, None, "query={query}");

        // Exact limit match must not report a spurious next_before_sequence.
        let exact = rooms
            .search(session_id, query.to_owned(), 26, None)
            .await
            .unwrap();
        assert_eq!(exact.items.len(), 26, "query={query}");
        assert_eq!(exact.next_before_sequence, None, "query={query}");

        // Cursor at sequence 1 has no older rows.
        let at_start = rooms
            .search(session_id, query.to_owned(), 25, Some(1))
            .await
            .unwrap();
        assert!(at_start.items.is_empty(), "query={query}");
        assert_eq!(at_start.next_before_sequence, None, "query={query}");
    }
}

#[tokio::test]
async fn room_search_expanding_unicode_lowercase_snippet_does_not_panic() {
    let dir = tempdir().unwrap();
    let (root, rooms) = open_room_store(dir.path()).await;
    let session_id = "room-search-unicode-snippet";
    root.create_session(
        session_id,
        "fp-room-search-unicode-snippet",
        &json!({ "title": "Room Search Unicode Snippet", "labels": [], "pinned": false }),
        1000,
    )
    .await
    .unwrap();

    let writer = root.data_writer().unwrap();
    writer
        .write(rooms.create_statement(session_id.to_owned()))
        .await
        .unwrap();

    // U+0130 ('İ') lowercases to 2 chars ("i\u{0307}"); repeating it before 'É' must not
    // overflow char-index slicing when building the match snippet.
    let expanding_text = format!("{}É tail", "İ".repeat(40));
    writer
        .write(rooms.post_statement(Post {
            session: session_id.to_owned(),
            id: "m-expanding".to_owned(),
            at: UnixMillis(1001),
            author: RoomAuthor::Human,
            content: MessageInput {
                preparation: Vec::new(),
                text: expanding_text,
                display_text: None,
                attachments: None,
                quotes: None,
                directory_references: None,
                inline_references: None,
                stage_context: None,
                turn_recommendations: None,
            },
            reply_to: None,
            mentions: Vec::new(),
            deliveries: Vec::new(),
            published_evidence: Vec::new(),
        }))
        .await
        .unwrap();

    writer
        .write(rooms.post_statement(Post {
            session: session_id.to_owned(),
            id: "m-spaced".to_owned(),
            at: UnixMillis(1002),
            author: RoomAuthor::Human,
            content: MessageInput {
                preparation: Vec::new(),
                text: format!("alpha  beta gamma {}ϕxµs", "x".repeat(130)),
                display_text: None,
                attachments: None,
                quotes: None,
                directory_references: None,
                inline_references: None,
                stage_context: None,
                turn_recommendations: None,
            },
            reply_to: None,
            mentions: Vec::new(),
            deliveries: Vec::new(),
            published_evidence: Vec::new(),
        }))
        .await
        .unwrap();

    let unicode_hits = rooms
        .search(session_id, "é".to_owned(), 10, None)
        .await
        .unwrap();
    assert_eq!(unicode_hits.items.len(), 1);
    assert_eq!(unicode_hits.items[0].message.id, "m-expanding");
    assert!(unicode_hits.items[0].snippet.contains('É'));

    for query in ["μs", "xμs", "φ", "φxµ"] {
        let hits = rooms
            .search(session_id, query.to_owned(), 10, None)
            .await
            .unwrap();
        assert_eq!(hits.items.len(), 1, "query={query}");
        assert!(hits.items[0].snippet.ends_with("µs"), "query={query}");
    }

    let spaced_hits = rooms
        .search(session_id, " beta ".to_owned(), 10, None)
        .await
        .unwrap();
    assert_eq!(spaced_hits.items.len(), 1);
    assert_eq!(spaced_hits.items[0].message.id, "m-spaced");

    let non_spaced_miss = rooms
        .search(session_id, " alpha".to_owned(), 10, None)
        .await
        .unwrap();
    assert!(non_spaced_miss.items.is_empty());
}
