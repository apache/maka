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
use maka_agent_state::{
    DriverDomain, Store,
    session_catalog::{Filter, Position, SessionCatalog, SideQuestions},
    session_groups::SessionGroupStore,
};
use maka_event_log::{
    RootStore,
    root::{RootNamespaces, RootOwner},
    sessions::{CatalogFilter, CatalogScope},
};
use serde_json::json;
use std::sync::Arc;
use tempfile::tempdir;
use uuid::Uuid;

async fn open_test_root(base: &std::path::Path) -> (Arc<RootStore>, Store) {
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
    let store = Store::new(data.clone(), DriverDomain::new(data).unwrap()).unwrap();
    (root, store)
}

async fn create_session(root: &RootStore, id: &str, title: &str) {
    root.create_session(
        id,
        &format!("fp-{id}"),
        &json!({
            "title": title,
            "labels": [],
            "pinned": false
        }),
        1000,
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn session_groups_crud_1to1_membership_catalog_and_cleanup() {
    let dir = tempdir().unwrap();
    let (root, store) = open_test_root(dir.path()).await;
    let owner: RunOwner =
        serde_json::from_value(json!({"deployment": Uuid::new_v4(), "namespace": []})).unwrap();
    let groups = SessionGroupStore::new(root.data_writer().unwrap(), owner.clone());
    let catalog =
        SessionCatalog::new(root.data_writer().unwrap(), owner.clone(), "s_".into()).unwrap();

    create_session(&root, "s_one", "First").await;
    create_session(&root, "s_two", "Second").await;

    let initial = groups.list().await.unwrap();
    assert!(initial.groups.is_empty());

    let g1_id = Uuid::new_v4().to_string();
    let g2_id = Uuid::new_v4().to_string();
    let g1 = groups
        .create(g1_id.clone(), "Alpha".into(), UnixMillis(100))
        .await
        .unwrap();
    let g2 = groups
        .create(g2_id.clone(), "Beta".into(), UnixMillis(200))
        .await
        .unwrap();
    assert_eq!(g1.position, 0);
    assert_eq!(g2.position, 1);

    let after_create = groups.list().await.unwrap();
    assert_eq!(
        after_create
            .groups
            .iter()
            .map(|g| g.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Alpha", "Beta"]
    );
    assert_ne!(initial.revision, after_create.revision);

    let renamed = groups
        .rename(g1_id.clone(), "Alpha Renamed".into(), UnixMillis(300))
        .await
        .unwrap()
        .expect("group exists");
    assert_eq!(renamed.name, "Alpha Renamed");
    assert_eq!(renamed.position, 0);

    groups
        .assign_session("s_one".into(), Some(g1_id.clone()), UnixMillis(400))
        .await
        .unwrap();
    let rec = catalog.record("s_one").await.unwrap().unwrap();
    assert_eq!(rec.group_id.as_deref(), Some(g1_id.as_str()));

    groups
        .assign_session("s_one".into(), Some(g2_id.clone()), UnixMillis(500))
        .await
        .unwrap();
    let rec = catalog.record("s_one").await.unwrap().unwrap();
    assert_eq!(rec.group_id.as_deref(), Some(g2_id.as_str()));

    let grouped_page = catalog
        .page(
            CatalogScope::Profile,
            None,
            Position::Start,
            Filter {
                base: CatalogFilter {
                    roots_only: true,
                    archived_only: false,
                    include_archived: false,
                },
                needs_you_only: false,
                room: None,
                side: SideQuestions::Hidden,
                exclude_incognito: false,
                grouped_only: true,
            },
            50,
        )
        .await
        .unwrap();
    assert_eq!(
        grouped_page
            .sessions
            .iter()
            .map(|r| r.metadata.id.as_str())
            .collect::<Vec<_>>(),
        vec!["s_one"]
    );

    assert!(groups.delete(g2_id.clone()).await.unwrap());
    let rec = catalog.record("s_one").await.unwrap().unwrap();
    assert_eq!(rec.group_id, None);

    let err = groups
        .assign_session("s_one".into(), Some(g2_id), UnixMillis(600))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("session group not found"), "{err}");

    groups
        .assign_session("s_two".into(), Some(g1_id.clone()), UnixMillis(700))
        .await
        .unwrap();
    assert_eq!(
        catalog
            .record("s_two")
            .await
            .unwrap()
            .unwrap()
            .group_id
            .as_deref(),
        Some(g1_id.as_str())
    );
    groups
        .assign_session("s_two".into(), None, UnixMillis(800))
        .await
        .unwrap();
    assert_eq!(
        catalog.record("s_two").await.unwrap().unwrap().group_id,
        None
    );

    groups
        .assign_session("s_two".into(), Some(g1_id.clone()), UnixMillis(900))
        .await
        .unwrap();
    let rec_before_remove = catalog.record("s_two").await.unwrap().unwrap();
    root.remove_session_family("s_two", rec_before_remove.metadata.revision)
        .await
        .unwrap();
    store
        .release_removed_session(owner, "s_two".into())
        .await
        .unwrap();
    assert!(catalog.record("s_two").await.unwrap().is_none());
    let grouped_after_remove = catalog
        .page(
            CatalogScope::Profile,
            None,
            Position::Start,
            Filter {
                base: CatalogFilter {
                    roots_only: true,
                    archived_only: false,
                    include_archived: true,
                },
                needs_you_only: false,
                room: None,
                side: SideQuestions::Hidden,
                exclude_incognito: false,
                grouped_only: true,
            },
            50,
        )
        .await
        .unwrap();
    assert!(grouped_after_remove.sessions.is_empty());
}
