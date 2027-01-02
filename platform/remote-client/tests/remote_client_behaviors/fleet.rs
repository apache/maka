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
use futures_util::future::BoxFuture;
use maka_remote_client::{
    FleetRouter, OperationState, PendingOperationJournal, PreparedRootMutation, RemoteClientError,
    RootId, RootTransport,
};
use std::io;
use tokio::{
    sync::{Notify, oneshot},
    task::JoinSet,
};

const CLEANUP_FAILURE: &str = "fixture cleanup failed after business result";

#[derive(Default)]
pub(super) struct CleanupGate {
    reached: Notify,
    release: Notify,
}

impl CleanupGate {
    pub(super) fn hold(self: Arc<Self>, context: &Context) -> Result<(), String> {
        let mut ticket = context
            .scope()
            .resources
            .reserve()
            .map_err(|err| err.to_string())?;
        ticket.start();
        let cancellation = context.scope().cancellation.clone();
        tokio::spawn(async move {
            cancellation.cancelled().await;
            self.reached.notify_one();
            self.release.notified().await;
            ticket.complete(Err(CLEANUP_FAILURE.into()));
        });
        Ok(())
    }
}

async fn paired_client(
    host: &Arc<Host>,
    route: &RelayEndpoint,
    device: &PairingDevice,
    saved: &SavedHosts,
    cancel: &CancellationToken,
    servers: &mut JoinSet<Result<(), String>>,
) -> (maka_remote_client::HostProfile, RemoteHostConnection) {
    let relay = Relay::new(route, None, Some(TOKEN.into())).unwrap();
    let transport = HostPeerTransport::bind(host, &[relay], true).await.unwrap();
    transport.wait_for_relay().await.unwrap();
    let (sender, ingress) = HostPeerTransport::ingress();
    servers.spawn({
        let cancel = cancel.clone();
        async move {
            transport
                .serve(sender, cancel, |_, _| {})
                .await
                .map_err(|error| error.to_string())
        }
    });
    servers.spawn({
        let host = Arc::clone(host);
        let cancel = cancel.clone();
        async move { host.serve_peer_streams(ingress, cancel).await }
    });
    let invite = host
        .prepare_peer_pairing(PeerPairingOptions {
            host_name: "Fleet fixture".into(),
            label: None,
            ttl_secs: None,
        })
        .await
        .unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let pending = PendingPairing::begin(device, &invite.uri, now, relay_auth(route), saved)
        .await
        .unwrap();
    let sas = pending.sas().to_owned();
    pending.confirm(&sas, None).await.unwrap()
}

fn relay_auth(route: &RelayEndpoint) -> Option<RelayAuthorization<'_>> {
    Some(RelayAuthorization {
        relay_url: &route.url,
        bearer: TOKEN,
    })
}

enum Interrupt {
    Disconnect,
    Suspend(oneshot::Sender<()>),
}

struct InterruptedTransport {
    connection: Arc<RemoteHostConnection>,
    journal: PendingOperationJournal,
    interrupt: std::sync::Mutex<Option<Interrupt>>,
}

impl RootTransport for InterruptedTransport {
    fn root_id(&self) -> &str {
        self.connection.root_id()
    }

    fn call<'a>(
        &'a self,
        endpoint: &'a str,
        method: &'a str,
        params: Value,
    ) -> BoxFuture<'a, Result<Value, RemoteClientError>> {
        self.connection.call(endpoint, method, params)
    }

    fn prepare_mutation<'a>(
        &'a self,
        op_id: Uuid,
        endpoint: &'a str,
        method: &'a str,
        params: Value,
    ) -> BoxFuture<'a, Result<Box<dyn PreparedRootMutation>, RemoteClientError>> {
        Box::pin(async move {
            let pending = self.journal.get(op_id).await.unwrap().unwrap();
            assert_eq!(pending.state, OperationState::Pending);
            assert_eq!(pending.payload_json, params.to_string());
            let prepared = self
                .connection
                .prepare_mutation(op_id, endpoint, method, params)
                .await?;
            let interrupt = self.interrupt.lock().unwrap().take().unwrap();
            Ok(Box::new(InterruptedConfirmation {
                prepared,
                interrupt,
            }) as Box<dyn PreparedRootMutation>)
        })
    }
}

struct InterruptedConfirmation {
    prepared: Box<dyn PreparedRootMutation>,
    interrupt: Interrupt,
}

impl PreparedRootMutation for InterruptedConfirmation {
    fn reference(&self) -> &Value {
        self.prepared.reference()
    }

    fn confirm(self: Box<Self>) -> BoxFuture<'static, Result<Value, RemoteClientError>> {
        Box::pin(async move {
            self.prepared.confirm().await?;
            match self.interrupt {
                Interrupt::Disconnect => {
                    Err(io::Error::from(io::ErrorKind::ConnectionReset).into())
                }
                Interrupt::Suspend(sent) => {
                    sent.send(()).unwrap();
                    std::future::pending().await
                }
            }
        })
    }
}

#[tokio::test]
async fn independent_hosts_share_one_relay_registration_but_not_connections() {
    timeout(DEADLINE, async {
        let (relay, route) = https_relay().await;
        let (dir, host_a) = logs_host().await;
        let (_dir, host_b) = logs_host().await;
        let device = PairingDevice::new(DeviceIdentity::generate().unwrap());
        let saved = SavedHosts::load(dir.path().join("hosts.json")).unwrap();
        let cancel = CancellationToken::new();
        let _cancel = cancel.clone().drop_guard();
        let mut servers = JoinSet::new();
        let (first, a) =
            paired_client(&host_a, &route, &device, &saved, &cancel, &mut servers).await;
        let (second, b) =
            paired_client(&host_b, &route, &device, &saved, &cancel, &mut servers).await;
        tokio::join!(read_logs(&a), read_logs(&b));
        a.close().await.unwrap();
        read_logs(&b).await;
        b.close().await.unwrap();

        let (a, b) = tokio::join!(
            first.reconnect(&device, relay_auth(&route)),
            second.reconnect(&device, relay_auth(&route)),
        );
        let (mut a, b) = (a.unwrap(), b.unwrap());
        for link in [&a, &b] {
            assert!(!link.path_summary().unwrap().direct);
        }
        tokio::join!(read_logs(&a), read_logs(&b));
        b.abort();
        let wrong = RelayAuthorization {
            relay_url: &route.url,
            bearer: "another-test-bearer",
        };
        assert!(matches!(
            second.reconnect(&device, Some(wrong)).await,
            Err(RemoteClientError::RelayAuth(_))
        ));
        read_logs(&a).await;
        let b = second.reconnect(&device, relay_auth(&route)).await.unwrap();
        assert!(
            host_a
                .revoke_peer_access(
                    PeerId::new(device.identity().public_key().to_string()).unwrap()
                )
                .await
                .unwrap()
        );
        assert!(matches!(
            a.disconnected().await,
            Err(RemoteClientError::PeerAccessRevoked)
        ));
        read_logs(&b).await;
        b.close().await.unwrap();
        cancel.cancel();
        for result in servers.join_all().await {
            result.unwrap();
        }
        host_a.shutdown().await.unwrap();
        host_b.shutdown().await.unwrap();
        relay.shutdown().await.unwrap();
    })
    .await
    .expect("independent relay Hosts did not stay connected");
}

#[tokio::test]
async fn explicit_fleet_routes_and_reopens_unacknowledged_operations() {
    let mut stage = "opening Hosts";
    timeout(DEADLINE, async {
        let (relay, route) = https_relay().await;
        let (dir_a, host_a) = logs_host().await;
        let (_dir_b, host_b) = logs_host().await;
        let client_dir = tempfile::tempdir().unwrap();
        let journal_path = client_dir.path().join("operations.sqlite");
        let device = PairingDevice::new(DeviceIdentity::load_or_create(&client_dir.path().join("device.ed25519")).unwrap());
        let second_device = PairingDevice::new(DeviceIdentity::load_or_create(&client_dir.path().join("second-device.ed25519")).unwrap());
        let saved = SavedHosts::load(client_dir.path().join("hosts.json")).unwrap();
        let cancel = CancellationToken::new();
        let _cancel = cancel.clone().drop_guard();
        let mut servers = JoinSet::new();
        stage = "pairing first Host";
        let (profile_a, remote_a) = paired_client(&host_a, &route, &device, &saved, &cancel, &mut servers).await;
        stage = "pairing second Host";
        let (_, remote_b) = paired_client(&host_b, &route, &second_device, &saved, &cancel, &mut servers).await;
        let a: RootId = host_a.root_id().parse().unwrap();
        let b: RootId = host_b.root_id().parse().unwrap();
        let unknown: RootId = "unregistered-root".parse().unwrap();
        let journal = PendingOperationJournal::open(&journal_path).await.unwrap();
        let fleet = FleetRouter::new(journal.clone());
        let remote_a = Arc::new(remote_a);
        assert!(matches!(
            fleet.register(b.clone(), remote_a.clone()),
            Err(RemoteClientError::RootIdMismatch { .. })
        ));
        fleet.register(a.clone(), remote_a.clone()).unwrap();
        fleet.register(b.clone(), Arc::new(remote_b)).unwrap();
        stage = "calling both Roots";
        let (first, second, missing) = tokio::join!(
            fleet.call(&a, "probe", "inspect", json!({})),
            fleet.call(&b, "probe", "inspect", json!({})),
            fleet.call(&unknown, "probe", "inspect", json!({})),
        );
        assert_eq!(first.unwrap(), json!({"root": a, "commits": 0}));
        assert_eq!(second.unwrap(), json!({"root": b, "commits": 0}));
        assert!(matches!(missing, Err(RemoteClientError::UnknownRoot(root)) if root == unknown));
        assert!(matches!(
            fleet.call_idempotent(&unknown, Uuid::new_v4(), "session", "probe", "record", json!({})).await,
            Err(RemoteClientError::UnknownRoot(root)) if root == unknown
        ));

        stage = "interrupting mutation delivery";
        let witness = PendingOperationJournal::open(&journal_path).await.unwrap();
        let pending_id = Uuid::new_v4();
        let uncertain_id = Uuid::new_v4();
        let (sent, mut acknowledged) = oneshot::channel();
        for (id, interrupt, payload) in [
            (uncertain_id, Interrupt::Disconnect, json!({"message": "lost response"})),
            (pending_id, Interrupt::Suspend(sent), json!({"message": "killed before saving"})),
        ] {
            fleet.register(a.clone(), Arc::new(InterruptedTransport {
                connection: remote_a.clone(),
                journal: witness.clone(),
                interrupt: std::sync::Mutex::new(Some(interrupt)),
            })).unwrap();
            let call = fleet.call_idempotent(&a, id, "session", "probe", "record", payload.clone());
            if id == uncertain_id {
                assert!(matches!(call.await, Err(RemoteClientError::Io(error)) if error.kind() == io::ErrorKind::ConnectionReset));
                assert!(matches!(
                    fleet.call_idempotent(&a, id, "session", "probe", "record", payload).await,
                    Err(RemoteClientError::OperationNeedsReconciliation(op)) if op == id
                ));
            } else {
                tokio::select! {
                    result = call => panic!("received a result before simulating app termination: {result:?}"),
                    () = async {
                        (&mut acknowledged).await.unwrap();
                        assert!(matches!(
                            fleet.call_idempotent(&a, id, "session", "probe", "record", payload).await,
                            Err(RemoteClientError::OperationInProgress(op)) if op == id
                        ));
                    } => {}
                }
            }
        }
        assert!(matches!(
            fleet.call_idempotent(&b, uncertain_id, "session", "probe", "record", json!({"message": "lost response"})).await,
            Err(RemoteClientError::OperationConflict(id)) if id == uncertain_id
        ));
        drop(fleet);
        witness.close().await.unwrap();
        journal.close().await.unwrap();
        stage = "closing the original client";
        Arc::into_inner(remote_a).unwrap().close().await.unwrap();

        let journal = PendingOperationJournal::open(&journal_path).await.unwrap();
        let pending = journal.unresolved(&a).await.unwrap();
        assert_eq!(pending.len(), 2);
        assert!(pending.iter().any(|op| op.op_id == pending_id && op.state == OperationState::Pending));
        assert!(pending.iter().any(|op| op.op_id == uncertain_id && op.state == OperationState::Uncertain));
        assert!(journal.unresolved(&b).await.unwrap().is_empty());
        let fleet = FleetRouter::new(journal.clone());
        stage = "reconnecting the original Root";
        let connection = profile_a.reconnect(&device, relay_auth(&route)).await.unwrap();
        fleet.register(a.clone(), Arc::new(connection)).unwrap();
        stage = "reconciling mutations";
        let (first, second) = tokio::join!(
            fleet.reconcile(&a, uncertain_id, "receipts"),
            fleet.reconcile(&a, pending_id, "receipts"),
        );
        assert_eq!(first.unwrap(), json!({"recorded": {"message": "lost response"}, "count": 1}));
        assert_eq!(second.unwrap(), json!({"recorded": {"message": "killed before saving"}, "count": 2}));
        assert!(matches!(
            fleet.call_idempotent(&a, uncertain_id, "session", "probe", "record", json!({"message": "different"})).await,
            Err(RemoteClientError::OperationConflict(id)) if id == uncertain_id
        ));
        assert_eq!(fleet.call(&a, "probe", "inspect", json!({})).await.unwrap(), json!({"root": a, "commits": 2}));

        let failed = Uuid::new_v4();
        for _ in 0..2 {
            assert!(matches!(
                fleet.call_idempotent(&a, failed, "session", "probe", "record", json!({"reject": true})).await,
                Err(RemoteClientError::HostRejected(diagnostic)) if diagnostic.contains("fixture rejected mutation")
            ));
        }
        assert_eq!(journal.get(failed).await.unwrap().unwrap().state, OperationState::Failed);
        let denied = Uuid::new_v4();
        let denial = fleet.call_idempotent(&a, denied, "session", "probe", "record", Value::Null).await.unwrap_err();
        let RemoteClientError::HostRejected(denial) = denial else {
            panic!("expected a prepare rejection, got {denial:?}")
        };
        assert_eq!(journal.get(denied).await.unwrap().unwrap().state, OperationState::Failed);
        assert!(journal.unresolved(&a).await.unwrap().is_empty());
        drop(fleet.unregister(&a));
        assert!(matches!(fleet.get(&a), Err(RemoteClientError::UnknownRoot(root)) if root == a));
        let expected = json!({"recorded": {"message": "lost response"}, "count": 1});
        assert_eq!(
            fleet.call_idempotent(&a, uncertain_id, "session", "probe", "record", json!({"message": "lost response"})).await.unwrap(),
            expected,
        );
        assert_eq!(fleet.reconcile(&a, uncertain_id, "receipts").await.unwrap(), expected);
        assert!(matches!(
            fleet.call_idempotent(&a, denied, "session", "probe", "record", Value::Null).await,
            Err(RemoteClientError::HostRejected(cached)) if cached == denial
        ));
        assert!(matches!(
            fleet.call_idempotent(&a, uncertain_id, "session", "probe", "record", json!({"message": "changed offline"})).await,
            Err(RemoteClientError::OperationConflict(op)) if op == uncertain_id
        ));

        stage = "shutting down both Hosts";
        cancel.cancel();
        while let Some(result) = servers.join_next().await {
            result.unwrap().unwrap();
        }
        host_a.shutdown().await.unwrap();
        host_b.shutdown().await.unwrap();
        relay.shutdown().await.unwrap();
        journal.close().await.unwrap();
        drop(dir_a);
    })
    .await
    .unwrap_or_else(|error| panic!("Fleet behavior test timed out while {stage}: {error}"));
}

#[tokio::test]
async fn reconcile_preserves_the_result_while_host_cleanup_is_blocked() {
    timeout(DEADLINE, async {
        let gate = Arc::new(CleanupGate::default());
        let (_root_dir, host) = logs_host_with_cleanup(Some(gate.clone())).await;
        let (relay, route) = https_relay().await;
        let client_dir = tempfile::tempdir().unwrap();
        let device = PairingDevice::new(DeviceIdentity::load_or_create(&client_dir.path().join("device.ed25519")).unwrap());
        let saved = SavedHosts::load(client_dir.path().join("hosts.json")).unwrap();
        let path = client_dir.path().join("journal.sqlite");
        let journal = PendingOperationJournal::open(&path).await.unwrap();
        let fleet = FleetRouter::new(journal.clone());
        let cancel = CancellationToken::new();
        let _cancel = cancel.clone().drop_guard();
        let mut servers = JoinSet::new();
        let (_, remote) = paired_client(&host, &route, &device, &saved, &cancel, &mut servers).await;
        let root = remote.root_id().parse::<RootId>().unwrap();
        let remote = Arc::new(remote);
        fleet.register(root.clone(), remote.clone()).unwrap();
        let id = Uuid::new_v4();
        let expected = json!({"recorded": {"message": "saved"}, "count": 1});
        {
            let call = fleet.call_idempotent(&root, id, "session", "probe", "record", json!({"message": "saved"}));
            tokio::select! {
                result = call => panic!("original call completed before cleanup was released: {result:?}"),
                () = gate.reached.notified() => {}
            }
        }

        let result = fleet.reconcile(&root, id, "receipts").await;
        assert!(matches!(
            result,
            Err(RemoteClientError::MutationCleanupUnconfirmed { result, .. })
                if matches!(*result, Ok(ref value) if value == &expected)
        ));
        drop(fleet);
        journal.close().await.unwrap();
        let journal = PendingOperationJournal::open(&path).await.unwrap();
        let [operation]: [_; 1] = journal.unresolved(&root).await.unwrap().try_into().ok().unwrap();
        assert_eq!(operation.op_id, id);
        assert_eq!(operation.state, OperationState::Uncertain);
        let provisional: Value = serde_json::from_str(&operation.unconfirmed_receipt_json.unwrap()).unwrap();
        assert_eq!(provisional["kind"], "cleanup_unconfirmed");
        assert_eq!(provisional["value"]["result"]["Ok"], expected);
        assert!(operation.receipt_json.is_none());
        assert_eq!(operation.cleanup_confirmed, Some(false));

        let fleet = FleetRouter::new(journal.clone());
        fleet.register(root.clone(), remote.clone()).unwrap();
        gate.release.notify_one();
        loop {
            match fleet.reconcile(&root, id, "receipts").await {
                Err(RemoteClientError::MutationCleanupUnconfirmed { .. }) => tokio::task::yield_now().await,
                Err(RemoteClientError::MutationCleanup { diagnostic, result, .. }) => {
                    assert!(diagnostic.contains(CLEANUP_FAILURE), "{diagnostic}");
                    assert_eq!(result.unwrap(), expected);
                    break;
                }
                other => panic!("expected the original business result and failed cleanup: {other:?}"),
            }
        }
        assert!(journal.unresolved(&root).await.unwrap().is_empty());
        let operation = journal.get(id).await.unwrap().unwrap();
        assert_eq!(operation.state, OperationState::Settled);
        assert!(operation.unconfirmed_receipt_json.is_none());
        assert!(operation.receipt_json.is_some());
        assert_eq!(operation.cleanup_confirmed, Some(false));
        drop(fleet.unregister(&root));
        assert!(matches!(
            fleet.reconcile(&root, id, "receipts").await,
            Err(RemoteClientError::MutationCleanup { diagnostic, .. }) if diagnostic.contains(CLEANUP_FAILURE)
        ));
        Arc::into_inner(remote).unwrap().close().await.unwrap();
        journal.close().await.unwrap();
        cancel.cancel();
        let errors: Vec<_> = servers.join_all().await.into_iter().filter_map(Result::err).collect();
        let [error] = errors.as_slice() else { panic!("expected exactly one Host failure: {errors:?}") };
        assert!(error.contains(CLEANUP_FAILURE), "{error}");
        assert!(host.shutdown().await.unwrap_err().contains(CLEANUP_FAILURE));
        relay.shutdown().await.unwrap();
    })
    .await
    .expect("cleanup receipt test timed out");
}

struct ReplayTransport {
    root: RootId,
    read_started: Notify,
    release_read: Notify,
    attempts: AtomicUsize,
    reject: std::sync::atomic::AtomicBool,
}

impl ReplayTransport {
    fn new(root: RootId) -> Self {
        Self {
            root,
            read_started: Notify::new(),
            release_read: Notify::new(),
            attempts: AtomicUsize::new(0),
            reject: std::sync::atomic::AtomicBool::new(false),
        }
    }
}

impl RootTransport for ReplayTransport {
    fn root_id(&self) -> &str {
        self.root.as_str()
    }

    fn call<'a>(
        &'a self,
        endpoint: &'a str,
        method: &'a str,
        reference: Value,
    ) -> BoxFuture<'a, Result<Value, RemoteClientError>> {
        Box::pin(async move {
            assert_eq!((endpoint, method), ("receipts", "read"));
            self.read_started.notify_one();
            self.release_read.notified().await;
            Ok(json!({"reference": reference, "receipt": {"kind": "not_recorded"}}))
        })
    }

    fn prepare_mutation<'a>(
        &'a self,
        op_id: Uuid,
        endpoint: &'a str,
        method: &'a str,
        params: Value,
    ) -> BoxFuture<'a, Result<Box<dyn PreparedRootMutation>, RemoteClientError>> {
        assert_eq!((endpoint, method, params), ("probe", "record", json!({})));
        let attempt = self.attempts.fetch_add(1, Ordering::SeqCst);
        let outcome = if self.reject.load(Ordering::SeqCst) {
            Err(RemoteClientError::HostRejected(
                "fixture prepare rejected".into(),
            ))
        } else {
            Ok(Box::new(ReplayMutation {
                reference: json!({"operation": op_id}),
                attempt,
            }) as Box<dyn PreparedRootMutation>)
        };
        Box::pin(std::future::ready(outcome))
    }
}

struct ReplayMutation {
    reference: Value,
    attempt: usize,
}

impl PreparedRootMutation for ReplayMutation {
    fn reference(&self) -> &Value {
        &self.reference
    }

    fn confirm(self: Box<Self>) -> BoxFuture<'static, Result<Value, RemoteClientError>> {
        let result = if self.attempt == 0 {
            Err(io::Error::from(io::ErrorKind::ConnectionReset).into())
        } else {
            Ok(json!({"attempt": self.attempt}))
        };
        Box::pin(std::future::ready(result))
    }
}

#[tokio::test]
async fn reconcile_keeps_its_transport_and_preserves_a_bound_request_on_prepare_rejection() {
    timeout(DEADLINE, async {
        let dir = tempfile::tempdir().unwrap();
        let journal = PendingOperationJournal::open(dir.path().join("journal.sqlite"))
            .await
            .unwrap();
        let fleet = FleetRouter::new(journal.clone());
        let root: RootId = "local-probe".parse().unwrap();
        let original = Arc::new(ReplayTransport::new(root.clone()));
        fleet.register(root.clone(), original.clone()).unwrap();
        let id = Uuid::new_v4();
        assert!(matches!(
            fleet.call_idempotent(&root, id, "session", "probe", "record", json!({})).await,
            Err(RemoteClientError::Io(error)) if error.kind() == io::ErrorKind::ConnectionReset
        ));

        original.reject.store(true, Ordering::SeqCst);
        original.release_read.notify_one();
        assert!(matches!(
            fleet.reconcile(&root, id, "receipts").await,
            Err(RemoteClientError::OperationNeedsReconciliation(op)) if op == id
        ));
        let [operation]: [_; 1] = journal
            .unresolved(&root)
            .await
            .unwrap()
            .try_into()
            .ok()
            .unwrap();
        assert_eq!(operation.op_id, id);
        assert_eq!(operation.state, OperationState::Uncertain);
        assert!(operation.reference_json.is_some());

        original.reject.store(false, Ordering::SeqCst);
        original.read_started.notified().await; // The previous receipt read.
        let replacement = Arc::new(ReplayTransport::new(root.clone()));
        let (result, ()) = tokio::join!(fleet.reconcile(&root, id, "receipts"), async {
            original.read_started.notified().await;
            fleet.register(root.clone(), replacement).unwrap();
            original.release_read.notify_one();
        });
        assert_eq!(result.unwrap(), json!({"attempt": 2}));
        journal.close().await.unwrap();
    })
    .await
    .expect("transport replacement test timed out");
}

#[tokio::test]
async fn journal_closes_shared_handles_and_rejects_a_newer_schema() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("journal.sqlite");
    let journal = PendingOperationJournal::open(&path).await.unwrap();
    let shared = journal.clone();
    journal.close().await.unwrap();
    assert!(matches!(
        shared.get(Uuid::new_v4()).await,
        Err(RemoteClientError::JournalClosed)
    ));

    let future_path = path.clone();
    tokio::task::spawn_blocking(move || {
        let db = rusqlite::Connection::open(future_path).unwrap();
        let version = db
            .pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
            .unwrap();
        assert_eq!(version, 2);
        db.pragma_update(None, "user_version", 3).unwrap();
    })
    .await
    .unwrap();
    assert!(matches!(
        PendingOperationJournal::open(path).await,
        Err(RemoteClientError::UnsupportedJournalSchema {
            found: 3,
            supported: 2
        })
    ));
}

struct NotExecutedTransport {
    root: RootId,
    direct: bool,
    reads: AtomicUsize,
}

impl RootTransport for NotExecutedTransport {
    fn root_id(&self) -> &str {
        self.root.as_str()
    }

    fn call<'a>(
        &'a self,
        endpoint: &'a str,
        method: &'a str,
        reference: Value,
    ) -> BoxFuture<'a, Result<Value, RemoteClientError>> {
        Box::pin(async move {
            assert_eq!((endpoint, method), ("receipts", "read"));
            self.reads.fetch_add(1, Ordering::SeqCst);
            Ok(json!({
                "reference": reference,
                "receipt": {
                    "kind": "recorded",
                    "cleanup": {"kind": "confirmed"},
                    "outcome": {
                        "kind": "not_executed",
                        "proof": {"kind": "provider_prevented_before_start"}
                    }
                }
            }))
        })
    }

    fn prepare_mutation<'a>(
        &'a self,
        op_id: Uuid,
        endpoint: &'a str,
        method: &'a str,
        params: Value,
    ) -> BoxFuture<'a, Result<Box<dyn PreparedRootMutation>, RemoteClientError>> {
        assert_eq!((endpoint, method, params), ("probe", "record", json!({})));
        Box::pin(std::future::ready(Ok(Box::new(NotExecutedMutation {
            reference: json!({"operation": op_id}),
            direct: self.direct,
        })
            as Box<dyn PreparedRootMutation>)))
    }
}

struct NotExecutedMutation {
    reference: Value,
    direct: bool,
}

impl PreparedRootMutation for NotExecutedMutation {
    fn reference(&self) -> &Value {
        &self.reference
    }

    fn confirm(self: Box<Self>) -> BoxFuture<'static, Result<Value, RemoteClientError>> {
        let result = if self.direct {
            Err(RemoteClientError::MutationNotExecuted)
        } else {
            Err(io::Error::from(io::ErrorKind::ConnectionReset).into())
        };
        Box::pin(std::future::ready(result))
    }
}

#[tokio::test]
async fn reconcile_settles_a_definitive_not_executed_receipt() {
    timeout(DEADLINE, async {
        let dir = tempfile::tempdir().unwrap();
        let journal = PendingOperationJournal::open(dir.path().join("journal.sqlite"))
            .await
            .unwrap();
        let fleet = FleetRouter::new(journal.clone());
        let root: RootId = "local-not-executed".parse().unwrap();

        // 1. Direct confirm returning MutationNotExecuted settles immediately.
        let direct_transport = Arc::new(NotExecutedTransport {
            root: root.clone(),
            direct: true,
            reads: AtomicUsize::new(0),
        });
        fleet
            .register(root.clone(), direct_transport.clone())
            .unwrap();
        let direct_id = Uuid::new_v4();
        assert!(matches!(
            fleet
                .call_idempotent(&root, direct_id, "session", "probe", "record", json!({}))
                .await,
            Err(RemoteClientError::MutationNotExecuted)
        ));
        assert!(journal.unresolved(&root).await.unwrap().is_empty());
        assert_eq!(
            journal.get(direct_id).await.unwrap().unwrap().state,
            OperationState::Failed
        );

        // 2. Interrupted confirm reconciled on reconnect settles the journal and caches the outcome.
        let reconnect_transport = Arc::new(NotExecutedTransport {
            root: root.clone(),
            direct: false,
            reads: AtomicUsize::new(0),
        });
        fleet
            .register(root.clone(), reconnect_transport.clone())
            .unwrap();
        let id = Uuid::new_v4();
        assert!(matches!(
            fleet
                .call_idempotent(&root, id, "session", "probe", "record", json!({}))
                .await,
            Err(RemoteClientError::Io(error)) if error.kind() == io::ErrorKind::ConnectionReset
        ));
        assert_eq!(journal.unresolved(&root).await.unwrap().len(), 1);

        assert!(matches!(
            fleet.reconcile(&root, id, "receipts").await,
            Err(RemoteClientError::MutationNotExecuted)
        ));
        assert!(journal.unresolved(&root).await.unwrap().is_empty());
        assert_eq!(
            journal.get(id).await.unwrap().unwrap().state,
            OperationState::Failed
        );
        assert_eq!(reconnect_transport.reads.load(Ordering::SeqCst), 1);

        // Subsequent reconcile replays the persisted receipt without re-querying the Host.
        assert!(matches!(
            fleet.reconcile(&root, id, "receipts").await,
            Err(RemoteClientError::MutationNotExecuted)
        ));
        assert_eq!(reconnect_transport.reads.load(Ordering::SeqCst), 1);

        journal.close().await.unwrap();
    })
    .await
    .expect("not_executed journal test timed out");
}

#[tokio::test]
async fn directory_keeps_two_relay_hosts_live() {
    use maka_remote_client::ServerConnection;
    use maka_remote_transport::{TlsTrust, maka_server::MakaServerClient};
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };

    timeout(DEADLINE * 2, async {
        let (relay, route) = https_relay().await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server_url = format!("http://{}", listener.local_addr().unwrap());
        let api_client = MakaServerClient::new(&server_url, TlsTrust::System).unwrap();
        let (_dir_a, host_a) = logs_host().await;
        let (_dir_b, host_b) = logs_host().await;
        let identity = DeviceIdentity::generate().unwrap();
        let cancel = CancellationToken::new();
        let _cancel = cancel.clone().drop_guard();
        let stop_a = cancel.child_token();
        let mut tasks = JoinSet::new();
        let mut hosts = Vec::new();
        for (host, stop) in [(&host_a, &stop_a), (&host_b, &cancel)] {
            let peer = host.device_identity().public_key().to_string();
            host.grant_peer_access(PeerId::new(identity.public_key().to_string()).unwrap())
                .await
                .unwrap();
            let relay_config = Relay::new(&route, None, Some(TOKEN.into())).unwrap();
            let transport = HostPeerTransport::bind(host, &[relay_config], true)
                .await
                .unwrap()
                .require_directory_grant(api_client.clone(), TOKEN.into())
                .unwrap();
            transport.wait_for_relay().await.unwrap();
            let (sender, ingress) = HostPeerTransport::ingress();
            let stopped = stop.clone();
            tasks.spawn(async move {
                transport
                    .serve(sender, stopped, |_, _| {})
                    .await
                    .map_err(|err| err.to_string())
            });
            let (host, stopped) = (host.clone(), stop.clone());
            hosts.push(json!({
                "rootId": host.root_id(), "peerId": peer, "displayName": "Relay fixture",
                "relayUrls": [&route], "capabilities": [], "lastHeartbeatAtMs": null,
                "joinedAtMs": 1, "revokedAtMs": null, "revision": 1, "online": true,
            }));
            tasks.spawn(async move { host.serve_peer_streams(ingress, stopped).await });
        }

        let api = tokio::spawn(async move {
            for _ in 0..4 {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                let mut line = String::new();
                stream.read_line(&mut line).await.unwrap();
                let body = match line.split_whitespace().nth(1).unwrap() {
                    "/api/v1/health" => json!({"ok": true, "relayUrls": [&route]}),
                    "/api/v1/directory" => json!({
                        "directoryRevision": 1, "hosts": hosts, "devices": [],
                        "revokedPeers": [], "revokedHosts": [], "relayAuthToken": TOKEN,
                    }),
                    path => panic!("unexpected request: {path}"),
                }
                .to_string();
                loop {
                    line.clear();
                    assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let membership = tempfile::tempdir().unwrap();
        let server = ServerConnection::save_membership(
            &membership.path().join("server.json"),
            &server_url,
            vec![],
            None,
            "fixture-device-token".into(),
            true,
            None,
        )
        .await
        .unwrap();

        let directory = server.directory().await.unwrap();
        let (a, b) = tokio::join!(
            directory.connect(&identity, &directory.hosts[0]),
            directory.connect(&identity, &directory.hosts[1]),
        );
        let a = a.expect("first concurrent relay dial");
        let b = b.expect("second concurrent relay dial");
        for link in [&a, &b] {
            assert!(!link.path_summary().unwrap().direct);
        }
        tokio::join!(read_logs(&a), read_logs(&b));
        b.close().await.unwrap();
        drop(directory);

        let refreshed = server.directory().await.unwrap();
        let b = refreshed
            .connect(&identity, &refreshed.hosts[1])
            .await
            .unwrap();
        for _ in 0..3 {
            tokio::join!(read_logs(&a), read_logs(&b));
        }
        stop_a.cancel();
        host_a.shutdown().await.unwrap();
        assert!(
            a.query("hostLogs", "read", json!({"position":{"kind":"tail"}}))
                .await
                .is_err(),
            "stopped Host A still answered"
        );
        read_logs(&b).await;
        b.close().await.unwrap();
        api.await.unwrap();
        cancel.cancel();
        for result in tasks.join_all().await {
            result.unwrap();
        }
        host_b.shutdown().await.unwrap();
        relay.shutdown().await.unwrap();
    })
    .await
    .expect("two relay-only Hosts did not stay connected");
}
