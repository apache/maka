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
//! Threads that Codex spread over several rollouts when the user reverted messages.
use futures_util::future::BoxFuture;
use maka_agent_facts::{import::Content, model::ModelPart};
use maka_capabilities::filesystem::{ReadDirectory, ReadRoot, database};
use maka_session_import::{
    Error, ExactMessage, ExactPart, ExactRecord, ExactSink,
    access::ReadSource,
    catalog::{Entry, Query},
    source::{Location, Selection, Source},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const THREAD: &str = "019a0000-0000-7000-8000-000000000001";
const PARENT: &str = "019a0000-0000-7000-8000-000000000002";
const FIRST: &str = "019a0000-0000-7000-8000-00000000000a";
const SECOND: &str = "019a0000-0000-7000-8000-00000000000b";
const THIRD: &str = "019a0000-0000-7000-8000-00000000000c";

struct Codex {
    directory: tempfile::TempDir,
    owner: maka_capabilities::call::Scope,
    view: ReadDirectory,
}
struct Rollout {
    path: String,
    /// Where each turn ends, after the metadata.
    ends: Vec<u64>,
}
impl Codex {
    async fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let owner = maka_capabilities::call::Issuer::default()
            .issue(
                maka_capabilities::call::Identity::Remote {
                    request_id: Uuid::new_v4(),
                },
                CancellationToken::new(),
            )
            .unwrap();
        let view = ReadRoot::open(directory.path())
            .await
            .unwrap()
            .bind_scope(&owner);
        Self {
            directory,
            owner,
            view,
        }
    }
    fn root(&self) -> PathBuf {
        self.directory.path().canonicalize().unwrap()
    }
    fn write(&self, name: &str, meta: Value, turns: &[&str]) -> Rollout {
        let path = if name.contains('/') {
            name.to_owned()
        } else {
            format!("sessions/2026/12/{name}")
        };
        let mut bytes = format!("{}\n", json!({"type":"session_meta","payload":meta}));
        let mut ends = Vec::new();
        for turn in turns {
            for row in [
                json!({"type":"event_msg","payload":{"type":"user_message","message":turn}}),
                json!({"type":"event_msg","payload":{"type":"agent_message","message":format!("re: {turn}")}}),
            ] {
                bytes.push_str(&format!("{row}\n"));
            }
            ends.push(bytes.len() as u64);
        }
        let file = self.directory.path().join(&path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let bytes = if path.ends_with(".zst") {
            zstd::bulk::compress(bytes.as_bytes(), 3).unwrap()
        } else {
            bytes.into_bytes()
        };
        std::fs::write(file, bytes).unwrap();
        Rollout { path, ends }
    }
    /// A thread whose second turn was reverted, and then the second turn after that.
    fn reverted_twice(&self) -> [Rollout; 3] {
        let opening = self.write(&opening(1, THREAD), meta(THREAD), &["one", "draft"]);
        let first = self.write(
            &revert(2, THREAD, FIRST),
            based(THREAD, THREAD, opening.ends[0]),
            &["two", "second draft"],
        );
        let second = self.write(
            &revert(3, THREAD, SECOND),
            based(THREAD, FIRST, first.ends[0]),
            &["three"],
        );
        [opening, first, second]
    }
    fn database(&self, thread: &str, path: &str) {
        database::query::execute_fixture(
            &self.root().join("state_5.sqlite"),
            &[
                database::Query {
                    sql: "CREATE TABLE threads (id TEXT, rollout_path TEXT, name TEXT)".into(),
                    parameters: vec![],
                },
                database::Query {
                    sql: "INSERT INTO threads VALUES (?, ?, 'Named chat')".into(),
                    parameters: vec![
                        database::Cell::Text(thread.into()),
                        database::Cell::Text(self.root().join(path).to_str().unwrap().into()),
                    ],
                },
            ],
        )
        .unwrap();
    }
    fn source(&self) -> Source {
        Source {
            id: Uuid::nil(),
            name: "Codex".into(),
            location: Location::Codex {
                root: self.root().to_str().unwrap().into(),
            },
        }
    }
    async fn list(&self, include_archived: bool) -> Vec<Entry> {
        let mut entries = Vec::new();
        let mut cursor = None;
        loop {
            let query = Query {
                cwd: None,
                text: String::new(),
                include_archived,
                limit: 1,
                cursor,
            };
            let page = self.source().catalog(self, query).await.unwrap();
            entries.extend(page.entries);
            cursor = page.next;
            if cursor.is_none() {
                return entries;
            }
        }
    }
    async fn titles(&self) -> Vec<String> {
        let mut titles: Vec<_> = self
            .list(false)
            .await
            .into_iter()
            .map(|entry| entry.title)
            .collect();
        titles.sort();
        titles
    }
    /// The conversation, which has to be the same in both readers.
    async fn import(&self, thread: &str, path: &str) -> Result<Vec<String>, Error> {
        let selection = Selection {
            source_id: Uuid::nil(),
            source_revision: 0,
            session_id: thread.into(),
            path: path.into(),
        };
        let mut sink = Messages::default();
        let exact = self.source().read_exact(self, &selection, &mut sink).await;
        let plain = self.source().read(self, &selection).await;
        let (exact, plain) = match (exact, plain) {
            (Ok(exact), Ok(plain)) => (exact, plain),
            (Err(exact), Err(plain)) => {
                assert_eq!(exact.to_string(), plain.to_string());
                return Err(exact);
            }
            _ => panic!("only one of the readers accepts this thread"),
        };
        assert_eq!(exact.fingerprint, plain.fingerprint);
        let ids: BTreeSet<_> = plain
            .records
            .iter()
            .map(|record| &record.source_message_id)
            .collect();
        assert_eq!(ids.len(), plain.records.len(), "message ids repeat");
        let texts: Vec<_> = plain
            .records
            .iter()
            .filter_map(|record| match &record.content {
                Content::User { text } | Content::Assistant { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(sink.texts(), texts);
        Ok(texts)
    }
    async fn error(&self, path: &str) -> String {
        self.import(THREAD, path).await.unwrap_err().to_string()
    }
    async fn close(self) {
        self.owner.finish().await.unwrap();
    }
}
impl ReadSource for Codex {
    fn directory(&self, _path: String) -> BoxFuture<'_, Result<ReadDirectory, Error>> {
        Box::pin(async { Ok(self.view.clone()) })
    }
    fn query_database(
        &self,
        input: database::Read,
    ) -> BoxFuture<'_, Result<Vec<database::Table>, database::Error>> {
        Box::pin(async move {
            let (cancel, stop) = (CancellationToken::new(), CancellationToken::new());
            database::query::read(Path::new(&input.path), input.queries, &cancel, &stop)
        })
    }
}

#[derive(Default)]
struct Messages(Vec<ExactMessage>);
impl ExactSink for Messages {
    fn record(&mut self, record: ExactRecord) -> BoxFuture<'_, Result<(), Error>> {
        self.0.extend(record.messages);
        Box::pin(async { Ok(()) })
    }
}
impl Messages {
    fn texts(&self) -> Vec<String> {
        self.0
            .iter()
            .flat_map(|message| &message.parts)
            .map(|part| match part {
                ExactPart::Input { content, .. } => content.text.clone(),
                ExactPart::Model {
                    part: ModelPart::Text { text, .. },
                } => text.to_string(),
                _ => panic!("unexpected part"),
            })
            .collect()
    }
}

fn opening(day: u8, thread: &str) -> String {
    format!("rollout-2026-12-{day:02}T00-00-00-{thread}.jsonl")
}
fn revert(day: u8, thread: &str, rollout: &str) -> String {
    format!("rollout-2026-12-{day:02}T00-00-00-{thread}_{rollout}.jsonl")
}
fn meta(thread: &str) -> Value {
    json!({"id":thread,"cwd":"/work","source":"cli"})
}
fn based(thread: &str, rollout: &str, end: u64) -> Value {
    json!({"id":thread,"cwd":"/work","source":"cli",
        "history_base":{"thread_id":rollout,"end_ordinal_exclusive":1,"end_byte_offset":end}})
}
fn replies(turns: &[&str]) -> Vec<String> {
    turns
        .iter()
        .flat_map(|turn| [(*turn).to_owned(), format!("re: {turn}")])
        .collect()
}

#[tokio::test]
async fn a_reverted_thread_is_listed_once_and_imports_only_what_was_kept() {
    let codex = Codex::new().await;
    let [opening, first, second] = codex.reverted_twice();
    let kept = replies(&["one", "two", "three"]);

    // Without a state database, the newest file continues the thread and the oldest names it.
    let listed = codex.list(false).await;
    assert_eq!(listed.len(), 1);
    assert_eq!(
        (listed[0].id.as_str(), listed[0].title.as_str()),
        (THREAD, "one")
    );
    assert_eq!(listed[0].path, second.path);
    assert_eq!(codex.import(THREAD, &second.path).await.unwrap(), kept);

    codex.database(THREAD, &second.path);
    let listed = codex.list(false).await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].title, "Named chat");
    assert_eq!(listed[0].path, second.path);

    // Each file is read as Codex would continue it, even if a later one exists.
    assert_eq!(
        codex.import(THREAD, &first.path).await.unwrap(),
        replies(&["one", "two", "second draft"])
    );
    assert_eq!(
        codex.import(THREAD, &opening.path).await.unwrap(),
        replies(&["one", "draft"])
    );
    codex.close().await;
}

#[tokio::test]
async fn a_reverted_thread_is_followed_through_archived_and_compressed_files() {
    let codex = Codex::new().await;
    let opening = codex.write(
        &format!("archived_sessions/{}.zst", opening(1, THREAD)),
        meta(THREAD),
        &["one", "draft"],
    );
    let first = codex.write(
        &format!("archived_sessions/{}", revert(2, THREAD, FIRST)),
        based(THREAD, THREAD, opening.ends[0]),
        &["two"],
    );
    assert!(codex.list(false).await.is_empty());
    let listed = codex.list(true).await;
    assert_eq!(listed.len(), 1);
    assert!(listed[0].archived);
    assert_eq!(
        (listed[0].path.as_str(), listed[0].title.as_str()),
        (first.path.as_str(), "one")
    );
    assert_eq!(
        codex.import(THREAD, &first.path).await.unwrap(),
        replies(&["one", "two"])
    );
    codex.close().await;
}

#[tokio::test]
async fn a_thread_can_be_reverted_more_often_than_a_view_may_hold_files() {
    let codex = Codex::new().await;
    let mut end = codex
        .write(&opening(1, THREAD), meta(THREAD), &["turn 0", "draft"])
        .ends[0];
    let mut base = THREAD.to_owned();
    let mut path = String::new();
    let turns: Vec<_> = (0..40).map(|turn| format!("turn {turn}")).collect();
    for turn in &turns[1..] {
        let rollout = Uuid::new_v4().to_string();
        let written = codex.write(
            &revert(2, THREAD, &rollout),
            based(THREAD, &base, end),
            &[turn, "draft"],
        );
        (path, end, base) = (written.path, written.ends[0], rollout);
    }
    let mut kept: Vec<_> = turns.iter().map(String::as_str).collect();
    kept.push("draft");
    assert_eq!(codex.import(THREAD, &path).await.unwrap(), replies(&kept));
    codex.close().await;
}

#[tokio::test]
async fn a_fork_imports_only_its_own_turns_after_a_revert() {
    let codex = Codex::new().await;
    let parent = codex.write(&opening(1, PARENT), meta(PARENT), &["parent"]);
    let mut forked = based(THREAD, PARENT, parent.ends[0]);
    forked["forked_from_id"] = json!(PARENT);
    let fork = codex.write(&opening(2, THREAD), forked.clone(), &["fork", "draft"]);
    let kept = codex.write(
        &revert(3, THREAD, FIRST),
        based(THREAD, THREAD, fork.ends[0]),
        &["again"],
    );
    // This revert went back to a turn from before the fork.
    let restarted = codex.write(&revert(4, THREAD, SECOND), forked, &["anew"]);
    assert_eq!(
        codex.import(THREAD, &restarted.path).await.unwrap(),
        replies(&["anew"])
    );
    assert_eq!(codex.titles().await, ["anew", "parent"]);
    // The turns of the fork stay readable when its parent is gone.
    std::fs::remove_file(codex.root().join(&parent.path)).unwrap();
    assert_eq!(
        codex.import(THREAD, &restarted.path).await.unwrap(),
        replies(&["anew"])
    );
    assert_eq!(
        codex.import(THREAD, &fork.path).await.unwrap(),
        replies(&["fork", "draft"])
    );
    assert_eq!(
        codex.import(THREAD, &kept.path).await.unwrap(),
        replies(&["fork", "again"])
    );
    codex.close().await;
}

/// The parent was itself reverted, so the fork continues a rollout whose id isn't the parent's.
#[tokio::test]
async fn a_fork_of_a_reverted_thread_ends_where_codex_says_it_began() {
    let codex = Codex::new().await;
    let opening_parent = codex.write(&opening(1, PARENT), meta(PARENT), &["parent", "draft"]);
    let parent = codex.write(
        &revert(2, PARENT, FIRST),
        based(PARENT, PARENT, opening_parent.ends[0]),
        &["parent again"],
    );
    let forked = |rollout: &str, ordinal: u64, end: u64| {
        let mut meta = based(THREAD, rollout, end);
        meta["forked_from_id"] = json!(PARENT);
        meta["forked_from_ordinal_exclusive"] = json!(5);
        meta["history_base"]["end_ordinal_exclusive"] = json!(ordinal);
        meta
    };
    let inherited = forked(FIRST, 5, parent.ends[0]);
    let fork = codex.write(&opening(3, THREAD), inherited.clone(), &["fork", "draft"]);
    let restarted = codex.write(&revert(4, THREAD, SECOND), inherited, &["anew"]);
    for parent_exists in [true, false] {
        if !parent_exists {
            std::fs::remove_file(codex.root().join(&parent.path)).unwrap();
        }
        assert_eq!(
            codex.import(THREAD, &restarted.path).await.unwrap(),
            replies(&["anew"])
        );
    }

    // Past the boundary, the missing rollout held turns of the fork itself.
    let kept = codex.write(
        &revert(5, THREAD, THIRD),
        forked(THREAD, 8, fork.ends[0]),
        &["again"],
    );
    assert_eq!(
        codex.import(THREAD, &kept.path).await.unwrap(),
        replies(&["fork", "again"])
    );
    std::fs::remove_file(codex.root().join(&fork.path)).unwrap();
    assert!(codex.error(&kept.path).await.contains("base is missing"));
    codex.close().await;
}

#[tokio::test]
async fn the_latest_revert_is_found_when_the_local_clock_went_back() {
    let codex = Codex::new().await;
    let opening = codex.write(&opening(1, THREAD), meta(THREAD), &["one", "draft"]);
    // File names have the local time, and daylight saving ended between these two.
    let first = codex.write(
        &format!("rollout-2026-11-01T01-55-00-{THREAD}_{FIRST}.jsonl"),
        based(THREAD, THREAD, opening.ends[0]),
        &["two", "second draft"],
    );
    let second = codex.write(
        &format!("rollout-2026-11-01T01-05-00-{THREAD}_{SECOND}.jsonl"),
        based(THREAD, FIRST, first.ends[0]),
        &["three"],
    );
    let listed = codex.list(false).await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].path, second.path);
    codex.close().await;
}

#[tokio::test]
async fn a_revert_that_kept_nothing_stands_alone() {
    let codex = Codex::new().await;
    codex.write(&opening(1, THREAD), meta(THREAD), &["draft"]);
    let only = codex.write(&revert(2, THREAD, FIRST), meta(THREAD), &["one", "draft"]);
    assert_eq!(
        codex.import(THREAD, &only.path).await.unwrap(),
        replies(&["one", "draft"])
    );
    assert_eq!(codex.titles().await, ["one"]);

    // A later revert continues from there, so the opening file still doesn't name the thread.
    let next = codex.write(
        &revert(3, THREAD, SECOND),
        based(THREAD, FIRST, only.ends[0]),
        &["two"],
    );
    assert_eq!(
        codex.import(THREAD, &next.path).await.unwrap(),
        replies(&["one", "two"])
    );
    assert_eq!(codex.titles().await, ["one"]);
    codex.close().await;
}

#[tokio::test]
async fn a_thread_with_unusable_history_fails_instead_of_losing_turns() {
    let codex = Codex::new().await;
    let opening = codex.write(&opening(1, THREAD), meta(THREAD), &["one", "draft"]);
    let end = opening.ends[0];
    let name = revert(2, THREAD, FIRST);

    let path = codex
        .write(&name, based(THREAD, SECOND, end), &["two"])
        .path;
    assert!(codex.error(&path).await.contains("base is missing"));

    codex.write(&name, based(THREAD, FIRST, end), &["two"]);
    assert!(codex.error(&path).await.contains("loop"));

    // Only a fork may continue another thread.
    let other = codex.write(
        &crate::codex_reverts::opening(1, PARENT),
        meta(PARENT),
        &["other"],
    );
    codex.write(&name, based(THREAD, PARENT, other.ends[0]), &["two"]);
    assert!(codex.error(&path).await.contains("another thread"));

    codex.write(&name, based(PARENT, THREAD, end), &["two"]);
    assert!(codex.error(&path).await.contains("differs from selected"));

    for end in [end - 1, end + 1, opening.ends[1] + 1] {
        codex.write(&name, based(THREAD, THREAD, end), &["two"]);
        assert!(
            codex
                .error(&path)
                .await
                .contains("does not end with a record")
        );
    }

    // The name of the earlier file says THREAD, but its contents belong to another thread.
    codex.write(&name, based(THREAD, THREAD, end), &["two"]);
    codex.write(&opening.path, meta(PARENT), &["one", "draft"]);
    assert!(codex.error(&path).await.contains("differs from selected"));
    codex.close().await;
}
