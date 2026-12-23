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

use crate::owner::settings_test_support::*;
use maka_agent_facts::configuration::policy::MemoryPolicy;
use maka_event_log::root::ROOT_DATABASE;
use rusqlite::{Connection, params};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const MEMORY_TERM: &str = "recallboundaryprobe";

async fn enable_memory(fx: &Boundary) {
    let revision = fx.policy().await.revision;
    assert!(matches!(
        fx.config
            .set_memory(
                revision,
                MemoryPolicy {
                    enabled: true,
                    agent_read_enabled: true,
                },
            )
            .await
            .expect("set memory policy"),
        maka_agent_facts::configuration::policy::RuntimePolicyMutationResult::Committed { .. }
    ));
}

async fn create_session(fx: &Boundary, title: &str) -> String {
    let created = fx
        .mutate(
            "create",
            json!({
                "title": title,
                "automaticTitle": false,
                "labels": [],
                "workspace": { "kind": "directory", "path": fx.ws_path },
                "backend": fx.backend()
            }),
        )
        .await;
    assert_eq!(created["kind"], "created", "{created}");
    created["session"]["id"]
        .as_str()
        .expect("session id")
        .to_owned()
}

fn open_root_database(path: &std::path::Path) -> Connection {
    let db = Connection::open(path).unwrap();
    db.busy_timeout(Duration::from_secs(5)).unwrap();
    db.execute_batch("PRAGMA foreign_keys=ON").unwrap();
    db.create_scalar_function(
        "maka_nfc",
        1,
        rusqlite::functions::FunctionFlags::SQLITE_UTF8
            | rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC
            | rusqlite::functions::FunctionFlags::SQLITE_INNOCUOUS,
        |ctx| ctx.get::<String>(0),
    )
    .unwrap();
    db
}

fn session_owner(db: &Connection, session: &str) -> String {
    db.query_row(
        "SELECT owner FROM agent_run_specs WHERE session=?1 LIMIT 1",
        [session],
        |row| row.get(0),
    )
    .unwrap()
}

fn seed_incomplete_evidence(db: &Connection, owner: &str) {
    let id = Uuid::new_v4().to_string();
    db.execute(
        "INSERT INTO agent_memories(namespace,scope,id,revision,assertion,mode,state,created_at,modified_at) VALUES(?1,'personal',?2,1,1,'auto_recall','active',1,1)",
        params![owner, id],
    )
    .unwrap();
    db.execute(
        "INSERT INTO agent_memory_versions(namespace,scope,id,revision,body,source,digest,disposition) VALUES(?1,'personal',?2,1,?3,'{}',?3,'current')",
        params![owner, id, format!("{MEMORY_TERM} preference")],
    )
    .unwrap();
    for _ in 0..5 {
        let operation = Uuid::new_v4();
        let source = json!({"kind": "user_operation", "operationId": operation});
        db.execute(
            "INSERT INTO agent_memory_evidence(namespace,scope,id,assertion,source,source_key) VALUES(?1,'personal',?2,1,?3,?4)",
            params![owner, id, source.to_string(), format!("user:{operation}")],
        )
        .unwrap();
    }
}

fn seed_conversation_gap(db: &Connection, owner: &str, session: &str) {
    let inserted = db
        .execute(
            "INSERT INTO agent_recall_gaps(owner,session,sequence,reason)
             SELECT owner,session,sequence,'boundary seeded gap' FROM agent_recall_heads
             WHERE owner=?1 AND session=?2",
            params![owner, session],
        )
        .unwrap();
    assert_eq!(inserted, 1);
}

async fn run_recall_with_gaps(memory_gap: bool, conversation_gap: bool) -> (String, String) {
    let script = Arc::new(Script::default());
    let mock = mock_ai(script.clone(), |_, _, n| async move {
        match n {
            0 => reply("seed turn"),
            1 => tool_call(
                "recall-boundary".into(),
                "Recall",
                json!({ "terms": [MEMORY_TERM] }),
            ),
            _ => reply("done"),
        }
    })
    .await;
    let fx = Boundary::open_with_recall(mock).await;
    enable_memory(&fx).await;
    let session = create_session(&fx, "recall-boundary").await;
    let first = fx.send(&session, json!("seed the conversation")).await;
    fx.wait_done(&session, &first).await;
    if conversation_gap {
        let request = fx.request();
        let mut stream = request
            .subscribe(
                "agent",
                0,
                "recall".into(),
                json!({"terms": ["seed"], "session_id": session, "limit": 1}),
                Default::default(),
            )
            .unwrap()
            .await
            .unwrap();
        assert!(stream.recv().await.is_none());
        let page = stream.completion().await;
        page.cleanup.unwrap();
        request.finish().await.unwrap();
        let indexed = page.result.unwrap();
        assert_eq!(indexed["complete"], true, "{indexed}");
        assert!(
            !indexed["passages"].as_array().unwrap().is_empty(),
            "{indexed}"
        );
    }
    let path = fx.root.canonical_path().join(ROOT_DATABASE);
    let session = tokio::task::spawn_blocking(move || {
        let db = open_root_database(&path);
        let owner = session_owner(&db, &session);
        if memory_gap {
            seed_incomplete_evidence(&db, &owner);
        }
        if conversation_gap {
            seed_conversation_gap(&db, &owner, &session);
        }
        session
    })
    .await
    .unwrap();
    let sent = fx
        .send(&session, json!("recall the stored preference"))
        .await;
    fx.wait_done(&session, &sent).await;
    fx.shutdown().await;
    let output = script
        .all()
        .await
        .into_iter()
        .find(|output| output.starts_with("Search complete: "))
        .expect("Recall tool output");
    (session, output)
}

#[tokio::test]
async fn search_result_keeps_memory_provenance_gaps_out_of_conversation_completeness() {
    tokio::time::timeout(Duration::from_secs(45), async {
        let (_session, output) = run_recall_with_gaps(true, false).await;
        assert!(output.starts_with("Search complete: true\n"), "{output}");
        assert!(output.contains("Memory evidence incomplete"), "{output}");
        assert!(!output.contains("was not fully read"), "{output}");
    })
    .await
    .expect("boundary test timed out");
}

#[tokio::test]
async fn search_result_reports_conversation_gaps_and_preserves_all_gaps() {
    tokio::time::timeout(Duration::from_secs(45), async {
        let (session, output) = run_recall_with_gaps(true, true).await;
        assert!(output.starts_with("Search complete: false\n"), "{output}");
        assert!(output.contains("Memory evidence incomplete"), "{output}");
        assert!(
            output.contains(&format!("Session {session} was not fully read")),
            "{output}"
        );
    })
    .await
    .expect("boundary test timed out");
}
