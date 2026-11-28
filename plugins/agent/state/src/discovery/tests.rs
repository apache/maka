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
use maka_event_log::{
    RootStore,
    root::{RootNamespaces, RootOwner},
};
use std::sync::Arc;

async fn fixture() -> (tempfile::TempDir, Arc<RootStore>, DiscoveryStore) {
    let dir = tempfile::tempdir().unwrap();
    let root = RootOwner::create(
        &dir.path().join("root"),
        &RootNamespaces {
            ownership: dir.path().join("owners"),
            control: dir.path().join("control"),
        },
    )
    .unwrap();
    let migrations = maka_event_log::ROOT_MIGRATIONS
        .iter()
        .chain(crate::MIGRATIONS)
        .copied()
        .collect::<Vec<_>>();
    let root = Arc::new(RootStore::open(Arc::new(root), &migrations).await.unwrap());
    let store = DiscoveryStore::new(
        root.clone(),
        &RunOwner {
            deployment: uuid::Uuid::new_v4(),
            namespace: maka_plugin_core::composition::InstanceId(vec![uuid::Uuid::new_v4()]),
        },
    )
    .unwrap();
    (dir, root, store)
}
fn dossier(topic: &str, signal: DossierSignal, weight: f64, expected: u64) -> DossierUpsert {
    DossierUpsert {
        topic_id: TopicId(topic.into()),
        title: topic.into(),
        summary_md: "evidence".into(),
        change_note: None,
        expected_revision: Some(expected),
        signal,
        priority_weight: weight,
        window_at: None,
        artifacts: vec![],
        replace_artifacts: false,
        choices: None,
        linked_task_ids: None,
    }
}
#[tokio::test]
async fn reviews_preserve_material_order_and_stale_writers_cannot_overwrite() {
    use DossierSignal::*;
    let (_dir, _root, s) = fixture().await;
    for (at, (topic, signal, weight)) in [
        ("green", Green, 90.),
        ("red", Red, 1.),
        ("yellow", Yellow, 9.),
        ("done", Done, 99.),
        ("red-new", Red, 1.),
        ("red-heavy", Red, 2.),
    ]
    .into_iter()
    .enumerate()
    {
        s.upsert_dossier(dossier(topic, signal, weight, 0), UnixMillis(at as i64 + 1))
            .await
            .unwrap();
    }
    let topic = TopicId("red".into());
    let result = s
        .upsert_dossier(dossier("red", Red, 1., 1), UnixMillis(25))
        .await
        .unwrap();
    assert!(!result.material_change);
    s.touch_dossier_checked(topic.clone(), UnixMillis(28))
        .await
        .unwrap();
    let record = s.get_dossier(topic.clone()).await.unwrap().unwrap();
    assert_eq!(
        (
            record.last_checked_at.0,
            record.last_material_change_at.0,
            record.revision
        ),
        (28, 2, 1)
    );
    let sorted: Vec<_> = s
        .list_dossiers()
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.title)
        .collect();
    assert_eq!(
        sorted,
        ["red-heavy", "red-new", "red", "yellow", "green", "done"]
    );
    let (a, b) = tokio::join!(
        s.upsert_dossier(dossier("red", Green, 1., 1), UnixMillis(40)),
        s.upsert_dossier(dossier("red", Yellow, 1., 1), UnixMillis(41))
    );
    assert_ne!(a.is_ok(), b.is_ok());
    let err = a.err().or(b.err()).unwrap();
    assert!(matches!(
        err.underlying(),
        StoreError::RevisionConflict { .. }
    ));
    for (name, expected) in [("red", 0), ("missing", 1)] {
        let e = s
            .upsert_dossier(dossier(name, Red, 0., expected), UnixMillis(42))
            .await
            .unwrap_err();
        assert!(matches!(
            e.underlying(),
            StoreError::RevisionConflict { .. }
        ));
    }
    assert_eq!(s.get_dossier(topic).await.unwrap().unwrap().revision, 2);
}
#[tokio::test]
async fn dossier_update_preserves_stable_title_and_merges_artifacts_by_default() {
    let (_d, _r, s) = fixture().await;
    let topic = TopicId("etf-check".into());

    let mut v1 = dossier("etf-check", DossierSignal::Yellow, 10.0, 0);
    v1.title = "ETF 轮动明早开跑：缺 4 只 CSV 数据".into();
    v1.artifacts = vec![DossierArtifact {
        path: "staging/etf-check/etf_signal_check.py".into(),
        sha256: Some("a".repeat(64)),
        purpose: "Pure-stdlib signal checker".into(),
    }];
    s.upsert_dossier(v1, UnixMillis(100)).await.unwrap();

    let mut v2 = dossier("etf-check", DossierSignal::Yellow, 10.0, 1);
    v2.title = String::new();
    v2.summary_md = "Checked again; still missing CSV data".into();
    v2.artifacts = vec![];
    s.upsert_dossier(v2, UnixMillis(200)).await.unwrap();

    let after_v2 = s.detail(topic.clone()).await.unwrap().unwrap();
    assert_eq!(after_v2.dossier.title, "ETF 轮动明早开跑：缺 4 只 CSV 数据");
    assert_eq!(after_v2.dossier.artifacts.len(), 1);

    let mut v3 = dossier("etf-check", DossierSignal::Done, 10.0, 2);
    v3.title = String::new();
    v3.summary_md = "Done".into();
    v3.replace_artifacts = true;
    s.upsert_dossier(v3, UnixMillis(300)).await.unwrap();
    let after_v3 = s.detail(topic).await.unwrap().unwrap();
    assert!(after_v3.dossier.artifacts.is_empty());
}

fn choice(key: &str, resolves: bool) -> DossierChoice {
    DossierChoice {
        key: key.into(),
        label: "Review".into(),
        detail: String::new(),
        recommended: false,
        resolves,
        instruction: "Review the finding".into(),
    }
}

#[tokio::test]
async fn resolve_invalidates_stale_workers_and_restores_prior_signal() {
    use DossierSignal::*;
    let (_dir, _root, store) = fixture().await;
    for signal in [Red, Green] {
        let topic = TopicId(signal.as_str().into());
        store
            .upsert_dossier(dossier(&topic.0, signal, 1., 0), UnixMillis(1))
            .await
            .unwrap();
        store
            .data
            .write(store.resolve_statement(topic.clone(), 1, true, UnixMillis(2)))
            .await
            .unwrap();
        let stale = store
            .upsert_dossier(dossier(&topic.0, signal, 1., 1), UnixMillis(3))
            .await
            .unwrap_err();
        assert!(matches!(
            stale.underlying(),
            StoreError::RevisionConflict { .. }
        ));
        store
            .data
            .write(store.resolve_statement(topic.clone(), 2, false, UnixMillis(4)))
            .await
            .unwrap();
        let detail = store.detail(topic).await.unwrap().unwrap();
        assert_eq!(detail.dossier.signal, signal);
        assert_eq!(
            detail
                .revisions
                .iter()
                .map(|r| (r.revision, r.signal))
                .collect::<Vec<_>>(),
            [(1, signal), (2, Done), (3, signal)]
        );
    }
}

#[tokio::test]
async fn choices_use_unicode_keys_current_versions_and_explicit_empty_replacement() {
    let (_dir, _root, s) = fixture().await;
    let topic = TopicId("choices".into());
    let key = "需要人工确认这个选项";
    let input = |expected, choices| {
        let mut d = dossier("choices", DossierSignal::Green, 1., expected);
        d.choices = choices;
        d
    };
    for keys in [
        vec!["same", " same "],
        vec!["first\n"],
        vec!["0123456789abcdefx"],
        vec!["a", "b", "c", "d", "e"],
    ] {
        assert!(
            s.upsert_dossier(
                input(
                    0,
                    Some(keys.into_iter().map(|k| choice(k, false)).collect())
                ),
                UnixMillis(1)
            )
            .await
            .is_err()
        );
    }
    s.upsert_dossier(input(0, Some(vec![choice(key, true)])), UnixMillis(1))
        .await
        .unwrap();
    let mut update = input(1, None);
    update.summary_md = "Updated evidence".into();
    s.upsert_dossier(update, UnixMillis(2)).await.unwrap();
    assert!(
        s.data
            .write(s.choose_statement(topic.clone(), 1, key.into(), None, UnixMillis(3)))
            .await
            .is_err()
    );
    assert!(
        s.data
            .write(s.choose_statement(topic.clone(), 2, "other".into(), None, UnixMillis(3)))
            .await
            .is_err()
    );
    s.data
        .write(s.choose_statement(topic.clone(), 2, key.into(), None, UnixMillis(4)))
        .await
        .unwrap();
    let detail = s.detail(topic.clone()).await.unwrap().unwrap();
    assert_eq!(detail.dossier.signal, DossierSignal::Done);
    let last = detail.revisions.last().unwrap();
    assert_eq!(
        (last.revision, last.chosen_key.as_deref(), last.chosen_at),
        (3, Some(key), Some(UnixMillis(4)))
    );
    assert!(
        s.upsert_dossier(input(2, None), UnixMillis(5))
            .await
            .is_err()
    );
    s.data
        .write(s.resolve_statement(topic.clone(), 3, false, UnixMillis(6)))
        .await
        .unwrap();
    s.upsert_dossier(input(4, Some(vec![])), UnixMillis(7))
        .await
        .unwrap();
    assert!(
        s.detail(topic.clone())
            .await
            .unwrap()
            .unwrap()
            .revisions
            .last()
            .unwrap()
            .choices
            .is_empty()
    );
    assert!(
        s.data
            .write(s.choose_statement(topic, 5, key.into(), None, UnixMillis(8)))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn history_retains_the_latest_twenty_revisions_per_topic() {
    let (_dir, _root, store) = fixture().await;
    for topic in ["other", "updated"] {
        store
            .upsert_dossier(dossier(topic, DossierSignal::Red, 1., 0), UnixMillis(1))
            .await
            .unwrap();
    }
    for previous in 1..23 {
        let mut update = dossier("updated", DossierSignal::Red, 1., previous);
        update.summary_md = format!("Evidence after revision {previous}");
        store
            .upsert_dossier(update, UnixMillis(previous as i64 + 1))
            .await
            .unwrap();
    }
    let updated = store
        .detail(TopicId("updated".into()))
        .await
        .unwrap()
        .unwrap();
    let revisions: Vec<_> = updated
        .revisions
        .iter()
        .map(|entry| entry.revision)
        .collect();
    assert_eq!(revisions, (4..=23).collect::<Vec<_>>());
    let other = store
        .detail(TopicId("other".into()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(other.revisions.len(), 1);
    assert_eq!(other.revisions[0].revision, 1);
}

#[tokio::test]
async fn history_errors_are_explicit_and_delete_cascades() {
    let (dir, _root, s) = fixture().await;
    let topic = TopicId("corrupt".into());
    s.upsert_dossier(dossier("corrupt", DossierSignal::Red, 1., 0), UnixMillis(1))
        .await
        .unwrap();
    let db = Connection::open(
        dir.path()
            .join("root")
            .join(maka_event_log::root::ROOT_DATABASE),
    )
    .unwrap();
    db.pragma_update(None, "foreign_keys", true).unwrap();
    db.execute(
        "UPDATE discovery_dossier_revisions SET choices_json='broken' WHERE owner=? AND topic_id=?",
        params![s.owner, topic.0],
    )
    .unwrap();
    assert!(s.detail(topic.clone()).await.is_err());
    assert!(
        s.upsert_dossier(
            dossier("corrupt", DossierSignal::Green, 1., 1),
            UnixMillis(2)
        )
        .await
        .is_err()
    );
    let stored:(u64,String)=db.query_row("SELECT revision,choices_json FROM discovery_dossier_revisions WHERE owner=? AND topic_id=?",params![s.owner,topic.0],|r|Ok((unsigned(r,0)?,r.get(1)?))).unwrap();
    assert_eq!(stored, (1, "broken".into()));
    db.execute(
        "DELETE FROM discovery_dossiers WHERE owner=? AND topic_id=?",
        params![s.owner, topic.0],
    )
    .unwrap();
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM discovery_dossier_revisions",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[tokio::test]
async fn unchanged_checks_are_silent_and_subject_titles_are_data() {
    let (_dir, _root, s) = fixture().await;
    for title in [
        "V8 engine crash",
        "v2 migration",
        "Fix: race",
        "10:30 standup",
    ] {
        let topic = TopicId(title.into());
        s.upsert_dossier(dossier(title, DossierSignal::Yellow, 1., 0), UnixMillis(1))
            .await
            .unwrap();
        let mut changes = s.subscribe();
        s.touch_dossier_checked(topic.clone(), UnixMillis(2))
            .await
            .unwrap();
        s.upsert_dossier(dossier(title, DossierSignal::Yellow, 1., 1), UnixMillis(3))
            .await
            .unwrap();
        assert!(!changes.has_changed().unwrap());
        assert_eq!(
            s.get_dossier(topic.clone())
                .await
                .unwrap()
                .unwrap()
                .last_checked_at,
            UnixMillis(3)
        );
        s.set_dossier_muted(topic, true, UnixMillis(4))
            .await
            .unwrap();
        changes.changed().await.unwrap();
    }
}

#[tokio::test]
async fn first_known_workspace_survives_later_updates_for_every_upsert_kind() {
    use serde_json::{Value, json};
    let (_dir, _root, store) = fixture().await;
    let original = json!({"workspace": "source", "binding": 1});
    let other = json!({"workspace": "other", "binding": 2});
    for topic in ["quiet", "reweighted", "material"] {
        let id = TopicId(topic.into());
        store
            .upsert_dossier(dossier(topic, DossierSignal::Yellow, 1., 0), UnixMillis(1))
            .await
            .unwrap();
        assert!(
            store
                .source_workspace::<Value>(id.clone())
                .await
                .unwrap()
                .is_none()
        );
        let mut update = dossier(topic, DossierSignal::Yellow, 1., 1);
        match topic {
            "material" => update.summary_md = "New evidence".into(),
            "reweighted" => update.priority_weight = 2.,
            _ => {}
        }
        let watch = store.subscribe();
        let saved = store
            .data
            .write(store.upsert_statement(
                update.clone(),
                None,
                Some(original.clone()),
                UnixMillis(2),
            ))
            .await
            .unwrap();
        assert_eq!(saved.revision, if topic == "material" { 2 } else { 1 });
        assert_eq!(watch.has_changed().unwrap(), topic != "quiet");
        assert_eq!(
            store.source_workspace::<Value>(id.clone()).await.unwrap(),
            Some(original.clone())
        );
        update.expected_revision = Some(saved.revision);
        update.summary_md = "Later evidence from another workspace".into();
        store
            .data
            .write(store.upsert_statement(update, None, Some(other.clone()), UnixMillis(3)))
            .await
            .unwrap();
        assert_eq!(
            store.source_workspace::<Value>(id).await.unwrap(),
            Some(original.clone())
        );
    }
}
