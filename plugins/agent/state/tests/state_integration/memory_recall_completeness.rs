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

use maka_agent_state::memory::{
    Scope, ScopeBinding,
    recall::{FactPage, SearchFacts},
};
use maka_event_log::{connection::Query, migration};
use rusqlite::{Connection, params};
use serde_json::json;
use uuid::Uuid;

fn open_database() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("PRAGMA foreign_keys=ON").unwrap();
    let migrations: Vec<_> = maka_event_log::ROOT_MIGRATIONS
        .iter()
        .chain(maka_agent_state::MIGRATIONS)
        .copied()
        .collect();
    migration::run(&db, &migrations).unwrap();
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

fn seed_memory(db: &Connection, body: &str, evidence: usize) {
    let namespace = "settings";
    let location = "personal";
    let id = Uuid::new_v4().to_string();
    db.execute(
        "INSERT INTO agent_memories(namespace,scope,id,revision,assertion,mode,state,created_at,modified_at) VALUES(?1,?2,?3,1,1,'auto_recall','active',1,1)",
        params![namespace, location, id],
    )
    .unwrap();
    db.execute(
        "INSERT INTO agent_memory_versions(namespace,scope,id,revision,body,source,digest,disposition) VALUES(?1,?2,?3,1,?4,'{}',?4,'current')",
        params![namespace, location, id, body],
    )
    .unwrap();
    for _ in 0..evidence {
        let operation = Uuid::new_v4();
        let source = json!({"kind": "user_operation", "operationId": operation});
        db.execute(
            "INSERT INTO agent_memory_evidence(namespace,scope,id,assertion,source,source_key) VALUES(?1,?2,?3,1,?4,?5)",
            params![
                namespace,
                location,
                id,
                source.to_string(),
                format!("user:{operation}")
            ],
        )
        .unwrap();
    }
}

fn search_facts(db: &Connection, term: &str) -> FactPage {
    SearchFacts {
        personal: Scope {
            namespace: "settings".into(),
            location: "personal".into(),
            binding: ScopeBinding::Personal,
        },
        project: None,
        terms: vec![term.into()],
        after: 0,
        limit: 16,
        since: None,
        until: None,
    }
    .execute(db)
    .unwrap()
}

#[test]
fn truncated_memory_evidence_reports_incomplete_page_gap() {
    let db = open_database();
    seed_memory(&db, "preferred editor theme", 5);
    let page = search_facts(&db, "preferred");
    assert_eq!(page.facts.len(), 1);
    assert_eq!(page.facts[0].sources.len(), 4);
    assert!(!page.facts[0].sources_complete);
    assert_eq!(page.gaps, vec!["Memory evidence incomplete".to_string()]);
}

#[test]
fn complete_memory_evidence_reports_no_gap() {
    let db = open_database();
    seed_memory(&db, "preferred editor theme", 4);
    let page = search_facts(&db, "preferred");
    assert_eq!(page.facts.len(), 1);
    assert_eq!(page.facts[0].sources.len(), 4);
    assert!(page.facts[0].sources_complete);
    assert!(page.gaps.is_empty());
}
