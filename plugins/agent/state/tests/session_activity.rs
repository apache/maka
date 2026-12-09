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
    durable::{
        BackendSpec, Budget, Fact, RunOrigin, RunOwner, RunSpec, SCHEMA_VERSION, Terminal, Trigger,
        UnixMillis,
    },
    execution::{CollaborationMode, ModelBinding},
    input::RunInput,
    language::Language,
};
use maka_agent_state::{
    Admission, Change, ContentBlob, DriverDomain, Store,
    session_catalog::{Filter, Position, SessionCatalog, SideQuestions},
};
use maka_event_log::{
    RootStore,
    root::{RootNamespaces, RootOwner},
    sessions::{CatalogFilter, CatalogScope},
};
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

async fn open_store(base: &std::path::Path) -> (RootStore, Store) {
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
    let root = RootStore::open(owner, &catalog).await.unwrap();
    let data = root.data_writer().unwrap();
    let store = Store::new(data.clone(), DriverDomain::new(data).unwrap()).unwrap();
    (root, store)
}

fn admission(owner: &RunOwner, session: &str, trigger: Trigger) -> Admission {
    let input = ContentBlob::json(&RunInput::Message {
        content: "fixture".to_owned().into(),
        request_fingerprint: None,
        source_messages: vec![],
    })
    .unwrap();
    let reference = input.reference().clone();
    let spec = RunSpec {
        schema_version: SCHEMA_VERSION,
        session_id: session.into(),
        owner: owner.clone(),
        turn_id: Uuid::new_v4().to_string(),
        origin: RunOrigin::Local,
        trigger,
        workspace: "/tmp".into(),
        permission_basis: maka_sandbox::workspace::PermissionBasis {
            boundary_revision: 1,
            binding: maka_sandbox::workspace::BindingStamp {
                id: Uuid::new_v4(),
                permission_epoch: 1,
            },
        },
        permission_ceiling: maka_sandbox::Permissions {
            sandbox: maka_sandbox::Sandbox::Disabled,
            approval: maka_sandbox::Approval::Never,
        },
        network_approval_ceiling: None,
        filesystem_approval_ceiling: None,
        backend: BackendSpec::Model {
            binding: ModelBinding {
                connection_id: "fixture".into(),
                connection_slug: "fixture".into(),
                model: "fixture".into(),
            },
            descriptor: reference.clone(),
        },
        collaboration: CollaborationMode::Agent,
        language: Language::EN,
        tool_discovery: false,
        allowed_tools: None,
        mcp_revision: None,
        compaction_prompt: None,
        memory_projection: None,
        memory_admission: Default::default(),
        automatic_memory_epoch: None,
        system_prompt: reference.clone(),
        tool_selection: reference.clone(),
        input: reference,
        budget: Budget {
            tokens: None,
            retries: 0,
            deadline: None,
        },
        budget_basis: None,
    };
    Admission::new(spec, UnixMillis(1000), vec![input])
}

#[tokio::test]
async fn goal_admission_waits_for_all_descendants_but_not_other_conversations() {
    let temp = tempfile::tempdir().unwrap();
    let (root, store) = open_store(temp.path()).await;
    let owner: RunOwner =
        serde_json::from_value(json!({"deployment":Uuid::new_v4(),"namespace":[Uuid::new_v4()]}))
            .unwrap();
    let catalog =
        SessionCatalog::new(root.data_writer().unwrap(), owner.clone(), "s_".into()).unwrap();
    for (id, parent) in [
        ("s_root", None),
        ("s_child", Some("s_root")),
        ("s_grandchild", Some("s_child")),
        ("s_other", None),
    ] {
        root.create_session(id, id, &json!({"title":id,"parentSessionId":parent}), 1000)
            .await
            .unwrap();
    }

    let start = |session: &str| {
        admission(
            &owner,
            session,
            Trigger::Message {
                message_id: Uuid::new_v4().to_string(),
            },
        )
    };
    let settle = |run, head| {
        let store = &store;
        async move {
            let claim = store.claim(run).await.unwrap();
            store
                .append(
                    &claim,
                    head,
                    vec![Change::new(
                        Fact::RunTerminated {
                            terminal: Terminal::Completed,
                            diagnostic: None,
                        },
                        UnixMillis(1001),
                    )],
                    vec![],
                )
                .await
                .unwrap();
        }
    };
    store.admit(start("s_other")).await.unwrap();
    let child = start("s_child");
    let child_run = child.run();
    let child_head = store.admit(child).await.unwrap().head;
    let deep = start("s_grandchild");
    let deep_run = deep.run();
    let deep_head = store.admit(deep).await.unwrap().head;
    let goal = admission(
        &owner,
        "s_root",
        Trigger::Goal {
            goal_id: Uuid::new_v4(),
        },
    );
    let idle = || store.session_tree_admits_run(owner.clone(), "s_root".into());
    assert!(!idle().await.unwrap());
    settle(child_run, child_head).await;

    let badge = || async {
        let page = catalog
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
                    grouped_only: false,
                },
                32,
            )
            .await
            .unwrap();
        page.sessions
            .iter()
            .find(|record| record.metadata.id == "s_root")
            .unwrap()
            .has_active_children
    };
    assert!(
        badge().await,
        "work below an idle child still lights up the root"
    );
    assert!(!idle().await.unwrap());
    let error = store.admit(goal.clone()).await.unwrap_err();
    assert!(
        matches!(error.underlying(), maka_event_log::StoreError::SessionBusy),
        "{error}"
    );
    assert!(store.latest_run("s_root".into()).await.unwrap().is_none());

    settle(deep_run, deep_head).await;
    assert!(!badge().await);
    assert!(
        idle().await.unwrap(),
        "unrelated work must not delay the Goal"
    );
    let run = goal.run();
    store.admit(goal).await.unwrap();
    assert_eq!(store.latest_run("s_root".into()).await.unwrap(), Some(run));
    root.close().await.unwrap();
}
