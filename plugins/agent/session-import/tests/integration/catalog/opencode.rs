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

use super::{DatabaseSource, Records, owner};
use maka_agent_facts::{history_snapshot::HistoricalRole, model::ModelPart};
use maka_capabilities::filesystem::{ReadRoot, database};
use maka_session_import::{
    ExactPart,
    source::{Location, Selection, Source},
};

#[tokio::test]
async fn archives_every_row_unchanged_beside_the_messages_it_holds() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let path = root.join("opencode.db");
    let part = |id: &str, message: &str, data: &str| database::Query {
        sql: "INSERT INTO part VALUES (?1,?2,'s',?3)".into(),
        parameters: [id, message, data]
            .map(|text| database::Cell::Text(text.into()))
            .into(),
    };
    let mut queries: Vec<database::Query> = [
        "CREATE TABLE session (id TEXT, parent_id TEXT, directory TEXT, title TEXT, revert TEXT)",
        "CREATE TABLE message (id TEXT, session_id TEXT, time_created INTEGER, data TEXT)",
        "CREATE TABLE part (id TEXT, message_id TEXT, session_id TEXT, data TEXT)",
        "INSERT INTO session VALUES ('s',NULL,'/work','Fix the parser',NULL)",
        r#"INSERT INTO message VALUES ('m1','s',1000,'{"role":"user"}')"#,
        r#"INSERT INTO message VALUES ('m2','s',2000,'{"role":"assistant"}')"#,
    ]
    .into_iter()
    .map(|sql| database::Query {
        sql: sql.into(),
        parameters: vec![],
    })
    .collect();
    queries.extend([
        part("p1", "m1", r#"{"type":"text","text":"Fix it"}"#),
        part("p2", "m2", r#"{"type":"reasoning","text":"Look first"}"#),
        part(
            "p3",
            "m2",
            r#"{"type":"tool","callID":"c","tool":"Read","state":{"status":"completed","input":{"path":"a"},"output":"one"}}"#,
        ),
        part("p4", "m2", r#"{"type":"step-finish"}"#),
    ]);
    database::query::execute_fixture(&path, &queries).unwrap();
    let scope = owner();
    let views = DatabaseSource {
        view: ReadRoot::open(&root).await.unwrap().bind_scope(&scope),
    };
    let database = path.to_str().unwrap().to_owned();
    let source = Source {
        id: uuid::Uuid::new_v4(),
        name: "OpenCode".into(),
        location: Location::OpenCode {
            database: database.clone(),
        },
    };
    let mut records = Records::default();
    let transcript = source
        .read_exact(
            &views,
            &Selection {
                source_id: source.id,
                source_revision: 1,
                session_id: "s".into(),
                path: database,
            },
            &mut records,
        )
        .await
        .unwrap();
    assert_eq!(transcript.title, "Fix the parser");
    assert_eq!(transcript.cwd.as_deref(), Some("/work"));

    let raw = |index: usize| String::from_utf8(records.0[index].raw_record.clone()).unwrap();
    assert_eq!(
        raw(0),
        r#"{"table":"session","columns":["id","parent_id","directory","title","revert"],"cells":[{"kind":"text","value":"s"},{"kind":"null"},{"kind":"text","value":"/work"},{"kind":"text","value":"Fix the parser"},{"kind":"null"}]}"#
    );
    assert_eq!(
        transcript.fingerprint.bytes,
        records
            .0
            .iter()
            .map(|record| record.raw_record.len() as u64)
            .sum::<u64>()
    );
    assert_eq!(
        transcript.fingerprint.sha256,
        "17e876b5214557af31b103d34c3f077b8ccd9b4b39b49bc34cd562e1f62e377e"
    );

    let held: Vec<_> = records
        .0
        .iter()
        .map(|record| {
            record
                .messages
                .iter()
                .map(|message| (message.turn_ordinal.0, message.role, message.parts.len()))
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(
        held,
        [
            vec![],
            vec![],
            vec![(0, HistoricalRole::User, 1)],
            vec![],
            vec![(0, HistoricalRole::Assistant, 1)],
            vec![
                (0, HistoricalRole::Assistant, 1),
                (0, HistoricalRole::Tool, 1)
            ],
            vec![],
        ]
    );
    assert!(matches!(
        &records.0[5].messages[0].parts[..],
        [ExactPart::Model { part: ModelPart::ToolCall { call } }] if call.id == "c"
    ));
    scope.finish().await.unwrap();
}
