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
use maka_remote_client::{PreparedRootMutation, RootTransport};
use std::{
    io,
    pin::Pin,
    sync::atomic::{AtomicUsize, Ordering},
};

type Reply<'a, T> =
    Pin<Box<dyn Future<Output = std::result::Result<T, RemoteClientError>> + Send + 'a>>;

struct Host {
    root: &'static str,
    commits: Arc<AtomicUsize>,
}

impl RootTransport for Host {
    fn root_id(&self) -> &str {
        self.root
    }

    fn call<'a>(&'a self, endpoint: &'a str, method: &'a str, input: Value) -> Reply<'a, Value> {
        Box::pin(async move {
            assert_eq!((endpoint, method), ("receipts", "read"));
            assert_eq!(input["root"], self.root);
            assert_eq!(self.commits.load(Ordering::SeqCst), 1);
            Ok(json!({
                "reference": input,
                "receipt": {
                    "kind": "recorded",
                    "outcome": {"kind":"returned","result":{"kind":"success","value":{"sessionId":"chat","kind":"accepted"}}},
                    "cleanup": {"kind":"confirmed"}
                }
            }))
        })
    }

    fn prepare_mutation<'a>(
        &'a self,
        id: Uuid,
        endpoint: &'a str,
        method: &'a str,
        input: Value,
    ) -> Reply<'a, Box<dyn PreparedRootMutation>> {
        Box::pin(async move {
            assert_eq!((endpoint, method), ("agent", "send"));
            assert_eq!(input, json!({"sessionId":"chat", "message":"Send once"}));
            Ok(Box::new(Prepared {
                reference: json!({"root":self.root, "operation":id}),
                commits: self.commits.clone(),
            }) as Box<dyn PreparedRootMutation>)
        })
    }
}

struct Prepared {
    reference: Value,
    commits: Arc<AtomicUsize>,
}

impl PreparedRootMutation for Prepared {
    fn reference(&self) -> &Value {
        &self.reference
    }

    fn confirm(self: Box<Self>) -> Reply<'static, Value> {
        Box::pin(async move {
            self.commits.fetch_add(1, Ordering::SeqCst);
            Err(io::Error::from(io::ErrorKind::ConnectionReset).into())
        })
    }
}

#[tokio::test]
async fn reopened_workbench_journal_restores_the_original_root_write() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("client.remote.sqlite");
    let root: RootId = "original".parse().unwrap();
    let other: RootId = "other".parse().unwrap();
    let host = Arc::new(Host {
        root: "original",
        commits: Arc::default(),
    });
    let id = Uuid::new_v4();
    let input = json!({"sessionId":"chat", "message":"Send once"});

    let first = RemoteMutations::open(path.clone()).await.unwrap();
    first.router.register(root.clone(), host.clone()).unwrap();
    assert!(matches!(
        first
            .router
            .call_idempotent(&root, id, WORKBENCH_SCOPE, "agent", "send", input.clone())
            .await,
        Err(RemoteClientError::Io(_)),
    ));
    first.journal.clone().close().await.unwrap();
    drop(first);

    let reopened = RemoteMutations::open(path).await.unwrap();
    assert!(reopened.pending(&other).await.unwrap().is_empty());
    let writes = reopened.pending(&root).await.unwrap();
    let [write] = writes.as_slice() else {
        panic!("expected the original unsettled write after reopening");
    };
    assert_eq!(write.root_id, root);
    assert_eq!(write.operation_id, id);
    assert_eq!(
        (write.endpoint.as_str(), write.method.as_str()),
        ("agent", "send")
    );
    assert_eq!(write.input, input);

    reopened
        .router
        .register(root.clone(), host.clone())
        .unwrap();
    let recovered = reopened
        .router
        .reconcile(&root, write.operation_id, "receipts")
        .await
        .unwrap();
    assert_eq!(recovered, json!({"sessionId":"chat","kind":"accepted"}));
    assert!(reopened.pending(&root).await.unwrap().is_empty());
    assert_eq!(host.commits.load(Ordering::SeqCst), 1);
    reopened.journal.clone().close().await.unwrap();
}

#[test]
fn stale_directory_response_after_rejection_cleanup_leaves_fleet_empty() {
    let remotes = StdMutex::new(BTreeMap::new());
    let server_epoch = AtomicU64::new(0);
    let revoked_slot = StdMutex::new(HashSet::new());
    let shutdown = CancellationToken::new();

    // Capture epoch before the in-flight directory request resolves.
    let expected_epoch = server_epoch.load(Ordering::Acquire);

    // Concurrent 401/403 rejection clears server-managed remotes and advances the epoch.
    clear_server_managed_remotes_locked(&remotes, &server_epoch, &revoked_slot);

    // Now the stale in-flight directory response arrives; it must be discarded completely.
    let remote_root: maka_remote_client::RegisteredRootId = "a".repeat(64).parse().unwrap();
    let peer_id: ServerPeerId = DeviceIdentity::generate()
        .unwrap()
        .public_key()
        .to_string()
        .try_into()
        .unwrap();
    let hosts = vec![maka_remote_client::ServerHostEntry {
        root_id: remote_root,
        peer_id,
        display_name: "Stale Remote".into(),
        capabilities: Vec::new(),
        relay_urls: Vec::new(),
        last_heartbeat_at_ms: Some(1),
        joined_at_ms: 1,
        revoked_at_ms: None,
        revision: 1,
        online: true,
    }];
    let revoked: HashSet<RootId> = ["b".repeat(64).parse().unwrap()].into_iter().collect();

    let to_dial = apply_directory_if_current(
        &remotes,
        &server_epoch,
        &revoked_slot,
        &shutdown,
        expected_epoch,
        "local-root",
        &hosts,
        &revoked,
    )
    .unwrap();

    assert!(to_dial.is_empty(), "stale directory must not trigger dials");
    assert!(
        remotes.lock().unwrap().is_empty(),
        "stale directory must not re-insert server-managed remotes after cleanup"
    );
    assert!(
        revoked_slot.lock().unwrap().is_empty(),
        "stale directory must not repopulate revoked set after cleanup"
    );
}

#[test]
fn registration_connection_state_honors_reconnect_grace_window() {
    let root_id: RootId = "c".repeat(64).parse().unwrap();
    let peer_id: ServerPeerId = DeviceIdentity::generate()
        .unwrap()
        .public_key()
        .to_string()
        .try_into()
        .unwrap();
    let now = Instant::now();
    let reg = Registration {
        server_peer: Some(peer_id),
        disconnected: DisconnectedState::Reconnecting {
            until: now + RECONNECT_GRACE,
        },
        last_error: Some("connection reset".into()),
        name: "Studio".into(),
        endpoints: Vec::new(),
        connection: None,
    };

    let during_grace = reg.info(&root_id, now + Duration::from_secs(2));
    assert_eq!(during_grace.state, RootConnectionState::Reconnecting);
    assert!(during_grace.connecting);
    assert!(!during_grace.connected);
    assert_eq!(during_grace.last_error.as_deref(), Some("connection reset"));

    // Once RECONNECT_GRACE expires, state transitions directly to Offline even if directory
    // refresh failed or never ran — never stalling in Connecting.
    let after_grace = reg.info(&root_id, now + RECONNECT_GRACE + Duration::from_millis(10));
    assert_eq!(after_grace.state, RootConnectionState::Offline);
    assert!(!after_grace.connecting);
    assert!(!after_grace.connected);
}
