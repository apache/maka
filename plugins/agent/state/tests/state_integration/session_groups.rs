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
    session_groups::{AssignSessionOutcome, SessionGroupStore},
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

async fn create_session(root: &RootStore, id: &str, title: &str, parent: Option<&str>) {
    let mut cfg = json!({
        "title": title,
        "labels": [],
        "pinned": false
    });
    if let Some(parent_id) = parent {
        cfg["parentSessionId"] = json!(parent_id);
    }
    root.create_session(id, &format!("fp-{id}"), &cfg, 1000)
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

    create_session(&root, "s_one", "First", None).await;
    create_session(&root, "s_two", "Second", None).await;
    create_session(&root, "s_child", "Child", Some("s_one")).await;

    let initial = groups.list().await.unwrap();
    assert!(initial.groups.is_empty());

    let default_filter = || Filter {
        base: CatalogFilter {
            roots_only: true,
            archived_only: false,
            include_archived: false,
        },
        activity: maka_agent_state::session_catalog::ActivityFilter::All,
        room: None,
        side: SideQuestions::Hidden,
        exclude_incognito: false,
        grouped_only: false,
        exclude_scheduled: false,
    };
    let rev_before_create = catalog
        .revision(CatalogScope::Profile, default_filter())
        .await
        .unwrap();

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

    // Creating/renaming empty groups must not spuriously advance catalog revision.
    let rev_after_group_defs = catalog
        .revision(CatalogScope::Profile, default_filter())
        .await
        .unwrap();
    assert_eq!(rev_before_create, rev_after_group_defs);

    assert_eq!(
        groups
            .assign_session("s_one".into(), Some(g1_id.clone()), UnixMillis(400))
            .await
            .unwrap(),
        AssignSessionOutcome::Assigned {
            group_id: Some(g1_id.clone()),
            changed: true,
        }
    );
    // Re-assigning to the same group is a no-op with changed=false.
    assert_eq!(
        groups
            .assign_session("s_one".into(), Some(g1_id.clone()), UnixMillis(405))
            .await
            .unwrap(),
        AssignSessionOutcome::Assigned {
            group_id: Some(g1_id.clone()),
            changed: false,
        }
    );
    let rec = catalog.record("s_one").await.unwrap().unwrap();
    assert_eq!(rec.group_id.as_deref(), Some(g1_id.as_str()));

    assert_eq!(
        groups
            .assign_session("s_one".into(), Some(g2_id.clone()), UnixMillis(500))
            .await
            .unwrap(),
        AssignSessionOutcome::Assigned {
            group_id: Some(g2_id.clone()),
            changed: true,
        }
    );
    let rec = catalog.record("s_one").await.unwrap().unwrap();
    assert_eq!(rec.group_id.as_deref(), Some(g2_id.as_str()));

    // Assigning an unpinned child session makes it visible to grouped queries with
    // roots_only=false without leaking it into ordinary roots_only=true views.
    assert_eq!(
        groups
            .assign_session("s_child".into(), Some(g1_id.clone()), UnixMillis(550))
            .await
            .unwrap(),
        AssignSessionOutcome::Assigned {
            group_id: Some(g1_id.clone()),
            changed: true,
        }
    );
    let root_only_all = catalog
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
                activity: maka_agent_state::session_catalog::ActivityFilter::All,
                room: None,
                side: SideQuestions::Hidden,
                exclude_incognito: false,
                grouped_only: false,
                exclude_scheduled: false,
            },
            50,
        )
        .await
        .unwrap();
    assert!(
        !root_only_all
            .sessions
            .iter()
            .any(|r| r.metadata.id == "s_child")
    );
    let grouped_page = catalog
        .page(
            CatalogScope::Profile,
            None,
            Position::Start,
            Filter {
                base: CatalogFilter {
                    roots_only: false,
                    archived_only: false,
                    include_archived: false,
                },
                activity: maka_agent_state::session_catalog::ActivityFilter::All,
                room: None,
                side: SideQuestions::Hidden,
                exclude_incognito: false,
                grouped_only: true,
                exclude_scheduled: false,
            },
            50,
        )
        .await
        .unwrap();
    let mut grouped_ids: Vec<&str> = grouped_page
        .sessions
        .iter()
        .map(|r| r.metadata.id.as_str())
        .collect();
    grouped_ids.sort_unstable();
    assert_eq!(grouped_ids, vec!["s_child", "s_one"]);

    // Deleting g2 clears s_one's membership and makes subsequent rename/assign return NotFound.
    assert!(groups.delete(g2_id.clone()).await.unwrap());
    assert!(!groups.delete(g2_id.clone()).await.unwrap());
    assert!(
        groups
            .rename(g2_id.clone(), "Ghost".into(), UnixMillis(590))
            .await
            .unwrap()
            .is_none()
    );
    let rec = catalog.record("s_one").await.unwrap().unwrap();
    assert_eq!(rec.group_id, None);
    assert_eq!(
        groups
            .assign_session("s_one".into(), Some(g2_id), UnixMillis(600))
            .await
            .unwrap(),
        AssignSessionOutcome::NotFound
    );

    // Assigning to an archived session returns Invalid inside the write transaction.
    root.set_session_archived::<serde_json::Value>("s_one", true, 650)
        .await
        .unwrap();
    assert_eq!(
        groups
            .assign_session("s_one".into(), Some(g1_id.clone()), UnixMillis(660))
            .await
            .unwrap(),
        AssignSessionOutcome::Invalid
    );

    assert_eq!(
        groups
            .assign_session("s_two".into(), Some(g1_id.clone()), UnixMillis(700))
            .await
            .unwrap(),
        AssignSessionOutcome::Assigned {
            group_id: Some(g1_id.clone()),
            changed: true,
        }
    );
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
    assert_eq!(
        groups
            .assign_session("s_two".into(), None, UnixMillis(800))
            .await
            .unwrap(),
        AssignSessionOutcome::Assigned {
            group_id: None,
            changed: true,
        }
    );
    assert_eq!(
        catalog.record("s_two").await.unwrap().unwrap().group_id,
        None
    );

    assert_eq!(
        groups
            .assign_session("s_two".into(), Some(g1_id.clone()), UnixMillis(900))
            .await
            .unwrap(),
        AssignSessionOutcome::Assigned {
            group_id: Some(g1_id.clone()),
            changed: true,
        }
    );
    assert_eq!(
        groups.member_group_id("s_two").await.unwrap().as_deref(),
        Some(g1_id.as_str())
    );
    let rec_before_remove = catalog.record("s_two").await.unwrap().unwrap();
    root.remove_session_family("s_two", rec_before_remove.metadata.revision)
        .await
        .unwrap();
    // Assigning a retired session is rejected atomically inside the write transaction.
    assert_eq!(
        groups
            .assign_session("s_two".into(), Some(g1_id.clone()), UnixMillis(910))
            .await
            .unwrap(),
        AssignSessionOutcome::NotFound
    );
    store
        .release_removed_session(owner, "s_two".into())
        .await
        .unwrap();
    assert!(catalog.record("s_two").await.unwrap().is_none());
    // Directly assert the agent_session_group_members row itself was deleted.
    assert_eq!(groups.member_group_id("s_two").await.unwrap(), None);
}
