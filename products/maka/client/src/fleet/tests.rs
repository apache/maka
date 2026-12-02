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
