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

use crate::host_support as host;

use futures_util::FutureExt;
use host::{Host, Result, Sandbox};
use maka_app_client::{Client, Journal, Subscription, SubscriptionEvent};
use maka_capabilities::call::Attachments;
use maka_host_runtime::application::host::Client as HostClient;
use maka_plugin_core::operation::{OperationOutcome, OperationReply, OperationResult, Receipt};
use serde_json::{Value, json};
use std::{future::Future, panic::AssertUnwindSafe, time::Duration};
use uuid::Uuid;

async fn phase<T>(name: &str, future: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::time::timeout(Duration::from_secs(30), future)
        .await
        .map_err(|_| format!("deadline waiting for {name}"))?
        .map_err(|error| format!("{name}: {error}"))
}

fn returned(reply: &OperationReply) -> Result<Value> {
    match &reply.receipt {
        Receipt::Recorded {
            outcome:
                OperationOutcome::Returned {
                    result: OperationResult::Success { value },
                },
            ..
        } => Ok(value.clone()),
        other => Err(format!("expected Returned success, got {other:?}")),
    }
}

async fn next_watch_item(watch: &mut Subscription, label: &str) -> Result<Value> {
    let event = tokio::time::timeout(Duration::from_secs(10), watch.next())
        .await
        .map_err(|_| format!("timeout waiting for {label}"))?
        .map_err(|e| format!("{label}: {e}"))?
        .ok_or_else(|| format!("notes.watch closed before {label}"))?;
    match event {
        SubscriptionEvent::Item(value) => Ok(value),
        SubscriptionEvent::Finished(value) => Err(format!(
            "expected SubscriptionEvent::Item for {label}, got Finished({value})"
        )),
    }
}

async fn run_notes_mutation(client: &Client, method: &str, input: Value) -> Result<Value> {
    let attempt = phase(
        &format!("open notes.{method}"),
        client.mutation(
            Uuid::new_v4(),
            "notes",
            method,
            input,
            Attachments::new(),
            None,
            Value::Null,
        ),
    )
    .await?;
    phase(&format!("prepare notes.{method}"), attempt.prepare()).await?;
    returned(&phase(&format!("confirm notes.{method}"), attempt.confirm()).await?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn notes_move_folder_routes_through_product_mutation_and_watch() {
    let sandbox = Sandbox::new()
        .await
        .expect("owned empty Unix HOME/Root/workspace");
    let mut hosts = Vec::new();
    let outcome = AssertUnwindSafe(async {
        tokio::time::timeout(Duration::from_secs(120), async {
            hosts.push(Host::spawn(&sandbox)?);
            let (mut ready, address) = phase("Host ready", hosts[0].ready()).await?;
            let epoch = ready.epoch();
            let journal = phase("open Journal", Journal::open(&sandbox.journal)).await?;
            let client = Client::new(
                phase("connect client", HostClient::connect(&address, Some(epoch))).await?,
                journal,
                "receipts".into(),
            )?;

            // Concurrent notes mutations (e.g. autosave + asset upload) must not contend
            // on the single-slot Settings journal lock.
            tokio::try_join!(
                run_notes_mutation(
                    &client,
                    "create",
                    json!({ "id": "a/specs/one", "title": "One", "content": "# One\n" }),
                ),
                run_notes_mutation(
                    &client,
                    "create",
                    json!({ "id": "a/specs/two", "title": "Two", "content": "# Two\n" }),
                ),
            )?;

            let mut watch = phase(
                "subscribe notes.watch",
                client.subscribe("notes", "watch", json!({})),
            )
            .await?;

            let moved = run_notes_mutation(
                &client,
                "moveFolder",
                json!({ "path": "a/specs", "targetPath": "archive/specs" }),
            )
            .await?;
            assert_eq!(moved["path"], "archive/specs");
            assert_eq!(moved["movedNotes"].as_array().map(Vec::len), Some(2));

            let event = next_watch_item(&mut watch, "folder_moved").await?;
            assert_eq!(event["kind"], "folder_moved");
            assert_eq!(event["fromPath"], "a/specs");
            assert_eq!(event["toPath"], "archive/specs");
            assert_eq!(event["movedNotes"].as_array().map(Vec::len), Some(2));

            let old_read = phase(
                "read old path",
                client.query("notes", "read", json!({ "id": "a/specs/one" })),
            )
            .await?;
            assert!(
                old_read["note"].is_null(),
                "old path should be gone: {old_read}"
            );
            let new_read = phase(
                "read moved path",
                client.query("notes", "read", json!({ "id": "archive/specs/one" })),
            )
            .await?;
            assert_eq!(new_read["note"]["id"], "archive/specs/one");

            // Empty folder move also routes cleanly and emits a single folder_moved event.
            run_notes_mutation(&client, "createFolder", json!({ "path": "empty_src" })).await?;
            let empty_moved = run_notes_mutation(
                &client,
                "moveFolder",
                json!({ "path": "empty_src", "targetPath": "archive/empty_dst" }),
            )
            .await?;
            assert_eq!(empty_moved["path"], "archive/empty_dst");
            assert_eq!(empty_moved["movedNotes"].as_array().map(Vec::len), Some(0));

            let empty_event = next_watch_item(&mut watch, "empty folder_moved").await?;
            assert_eq!(empty_event["kind"], "folder_moved");
            assert_eq!(empty_event["fromPath"], "empty_src");
            assert_eq!(empty_event["toPath"], "archive/empty_dst");
            assert_eq!(empty_event["movedNotes"].as_array().map(Vec::len), Some(0));

            let renamed = run_notes_mutation(
                &client,
                "moveNote",
                json!({"id":"archive/specs/one","targetId":"archive/specs/New","title":"New"}),
            )
            .await?;
            assert_eq!(renamed["note"]["content"], "# New\n");
            let event = next_watch_item(&mut watch, "moved").await?;
            assert_eq!(event["kind"], "moved");
            assert_eq!(event["toId"], "archive/specs/New");
            assert_eq!(event["revision"], renamed["note"]["revision"]);

            let deleted = run_notes_mutation(
                &client,
                "deleteFolder",
                json!({"path":"archive","recursive":true}),
            )
            .await?;
            assert_eq!(deleted["deleted"], true);
            let event = next_watch_item(&mut watch, "folder_deleted").await?;
            assert_eq!(event["kind"], "folder_deleted");
            assert_eq!(event["path"], "archive");
            let mut ids: Vec<String> =
                serde_json::from_value(event["deletedIds"].clone()).map_err(|e| e.to_string())?;
            ids.sort();
            assert_eq!(ids, ["archive/specs/New", "archive/specs/two"]);
            let after = phase(
                "read after delete",
                client.query("notes", "read", json!({"id":"archive/specs/New"})),
            )
            .await?;
            assert!(after["note"].is_null());

            drop(watch);
            phase("close client", client.close()).await?;
            phase("quit Host", hosts[0].quit(&mut ready)).await?;
            Ok::<_, String>(())
        })
        .await
        .map_err(|_| "notes_move_folder deadline".to_owned())?
    })
    .catch_unwind()
    .await;

    for process in &mut hosts {
        let _ = phase("cleanup Host", process.cleanup()).await;
    }
    match outcome {
        Err(panic) => std::panic::resume_unwind(panic),
        Ok(Err(error)) => panic!("{error}"),
        Ok(Ok(())) => {}
    }
}
