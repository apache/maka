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

use maka_agent_facts::durable::{RunOwner, UnixMillis};
use maka_agent_state::{MIGRATIONS, room::RoomStore};
use maka_event_log::{
    ROOT_MIGRATIONS, RootStore,
    root::{ROOT_DATABASE, RootNamespaces, RootOwner},
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

#[tokio::test]
async fn upgrade_renames_only_active_default_bot_titles_in_sessions_and_rooms()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let owner = Arc::new(RootOwner::create(
        &temp.path().join("root"),
        &RootNamespaces {
            ownership: temp.path().join("owners"),
            control: temp.path().join("control"),
        },
    )?);
    let db = owner.canonical_path().join(ROOT_DATABASE);
    let mut migrations: Vec<_> = ROOT_MIGRATIONS.iter().chain(MIGRATIONS).copied().collect();
    migrations.sort_by_key(|m| m.version);
    let old = RootStore::open(
        owner.clone(),
        &migrations[..migrations.partition_point(|m| m.version < 104)],
    )
    .await?;
    let cases = [
        ("plain", "bot", Some("Bot"), "Baka", 2),
        ("a_one", "a_bot", Some("Maka Bot"), "Baka", 2),
        ("b_two", "b_bot", Some(""), "Baka", 2),
        ("c_three", "c_bot", None, "Baka", 2),
        ("d_four", "d_bot", Some("Jarvis"), "Jarvis", 1),
        ("ordinary", "other_bot", Some("Bot"), "Bot", 1),
        ("restored", "former/restored", Some("Bot"), "Bot", 1),
        ("z_old", "z_bot", Some("Bot"), "Bot", 2),
        (
            "former",
            "former/former",
            Some("Bot · 12-12 23:40"),
            "Bot · 12-12 23:40",
            2,
        ),
    ];
    let run_owner: RunOwner = serde_json::from_value(json!({
        "deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]
    }))?;
    for (id, _, title, _, _) in cases {
        old.create_session(id, id, &json!({"title": title, "labels": ["keep"]}), 1)
            .await?;
    }
    old.create_session("room", "room", &json!({"title": "Room"}), 1)
        .await?;
    {
        let data = old.data_writer()?;
        let rooms = RoomStore::new(data.clone(), run_owner.clone());
        data.write(rooms.create_statement("room".into())).await?;
        data.write(rooms.add_members_statement(
            "room".into(),
            cases.iter().map(|case| case.0.to_owned()).collect(),
            UnixMillis(2),
        ))
        .await?;
    }
    for id in ["former", "z_old"] {
        old.set_session_archived::<Value>(id, true, 3).await?;
    }
    old.shutdown().await?;
    drop(old);

    let revisions = |c: &Connection| {
        c.query_row(
            "SELECT s.revision, a.revision
             FROM session_catalog_revision s, agent_catalog_revision a",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
        )
    };
    let before = {
        let c = Connection::open(&db)?;
        for (id, key, ..) in cases {
            c.execute(
                "INSERT INTO plugin_data(package_id, scope_id, key, revision, value_json)
                 VALUES ('maka.bot', 'profile', ?1, 1, json_object('sessionId', ?2))",
                params![key, id],
            )?;
        }
        revisions(&c)?
    };

    let root = RootStore::open(owner, &migrations).await?;
    let rooms = RoomStore::new(root.data_writer()?, run_owner);
    let members = rooms.state("room").await?.members;
    for (id, _, _, expected, revision) in cases {
        let session = root.get_session::<Value>(id).await?.unwrap();
        assert_eq!(
            session.configuration,
            json!({"title": expected, "labels": ["keep"]}),
            "{id}"
        );
        assert_eq!(session.revision, revision, "{id}");
        assert_eq!(session.archived, matches!(id, "former" | "z_old"));
        let member = members.iter().find(|m| m.session_id == id).unwrap();
        assert_eq!(member.title, expected, "{id}");
    }
    assert_eq!(
        revisions(&Connection::open(&db)?)?,
        (before.0 + 1, before.1 + 1)
    );
    root.shutdown().await?;
    Ok(())
}
