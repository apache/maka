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

use maka_event_log::{
    ROOT_MIGRATIONS,
    root::{RootNamespaces, RootOwner, private_directory},
    root_store::RootStore,
};
use maka_host_runtime::{
    application::{
        host::{
            AuthenticatedPeerStream, Channel, Client, Configuration, Host, LifecycleMode,
            LocalCall, OpenChannel, Options, PeerId, PeerPairingOptions, VERSION,
            protocol::{Opening, Request, Response, SessionControl},
            update,
            websocket::{self, WebSocketListener},
        },
        logs,
        transport::{GATEWAY, Reply, wire},
    },
    ipc::LocalListener,
};
use maka_packages::Package;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::mpsc,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

fn package(id: &str, host: Value) -> Package {
    Package::new(BTreeMap::from([(
        "maka.extension.json".into(),
        serde_json::to_vec(&json!({"schemaVersion":1,"id":id,"application":{"host":host}}))
            .unwrap(),
    )]))
    .unwrap()
}

async fn logs_host() -> (tempfile::TempDir, Arc<Host>, Configuration) {
    let (dir, host, configuration, _) = logs_host_with_store().await;
    (dir, host, configuration)
}

async fn logs_host_with_store() -> (tempfile::TempDir, Arc<Host>, Configuration, Arc<RootStore>) {
    let dir = tempfile::tempdir().unwrap();
    private_directory(dir.path()).unwrap();
    let root = Arc::new(
        RootOwner::create(
            &dir.path().join("root"),
            &RootNamespaces {
                ownership: dir.path().join("ownership"),
                control: dir.path().join("control"),
            },
        )
        .unwrap(),
    );
    let store = Arc::new(RootStore::open(root, ROOT_MIGRATIONS).await.unwrap());
    let contract = logs::contract();
    let logs = package(
        "test.logs",
        json!({
            "implementation":{"kind":"native","implementation":logs::HOST_LOGS},
            "configuration":{"type":"object"},"imports":{},
            "exports":{"HostLogs":{"contract":contract,"availability":"required"}}
        }),
    );
    let gateway = package(
        "test.gateway",
        json!({
            "implementation":{"kind":"native","implementation":GATEWAY},
            "configuration":{"type":"object"},"exports":{},
            "imports":{"hostLogs":{"contract":contract,"cardinality":{"kind":"one"}}}
        }),
    );
    let consumer = Uuid::new_v4();
    let deployment = Uuid::new_v4();
    let source = store.commit_application(
        deployment, 0,
        serde_json::from_value(json!({"instances":{
            "logs":{"key":Uuid::new_v4(),"package":{"source":"pinned","package":logs.application_ref()},"usePackage":"host"},
            "gateway":{"key":consumer,"package":{"source":"pinned","package":gateway.application_ref()},"usePackage":"host",
                "bindings":{"hostLogs":[{"kind":"instance","path":["logs"],"export":"HostLogs"}]}}
        }})).unwrap(),
        vec![], vec![logs, gateway],
    ).await.unwrap();
    let configuration = Configuration::PublicHost {
        endpoints: serde_json::from_value(json!({
            "hostLogs":{"consumer":[consumer],"import":"hostLogs","grant":{"methods":["read","watch"],"recovery":false}}
        })).unwrap(),
        product_methods: Default::default(),
    };
    store
        .select_committed_application_launch(source, serde_json::to_value(&configuration).unwrap())
        .await
        .unwrap();
    let host = Host::open_with_options(
        store.clone(),
        deployment,
        Default::default(),
        None,
        configuration.clone(),
        Options {
            lifecycle_mode: LifecycleMode::Ephemeral,
            update: Some(|_, _| {
                Box::pin(async {
                    Ok(update::Status {
                        target: update::Target {
                            deployment_id: Uuid::new_v4(),
                            config_revision: 1,
                            policy_revision: 0,
                        },
                        policy: update::Policy::Manual,
                        current_version: "fixture".into(),
                        available_version: None,
                        phase: update::Phase::Idle,
                        last_error: None,
                        active_calls: 0,
                        nightly_supported: true,
                        can_cancel: false,
                    })
                })
            }),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    (dir, host, configuration, store)
}

#[tokio::test]
async fn paired_devices_survive_revision_changes_but_are_scoped_to_the_deployment() {
    let (_dir, host, configuration, store) = logs_host_with_store().await;
    let root = store.owned_root().unwrap();
    let source = host.source().clone();
    let peer = PeerId::new("paired-device".into()).unwrap();
    host.grant_peer_access(peer.clone()).await.unwrap();

    let next = store
        .load_application(source.deployment)
        .await
        .unwrap()
        .unwrap();
    let (next, packages, _, _) = next.into_parts();
    let next = store
        .commit_application(
            source.deployment,
            source.revision,
            next.input,
            next.remote_exports,
            packages,
        )
        .await
        .unwrap();
    assert_ne!(source.revision, next.revision);
    host.shutdown().await.unwrap();
    drop((host, store));

    let store = Arc::new(
        RootStore::open(root.clone(), ROOT_MIGRATIONS)
            .await
            .unwrap(),
    );
    let host = Host::open(
        store.clone(),
        next.deployment,
        Default::default(),
        None,
        configuration.clone(),
    )
    .await
    .unwrap();
    assert!(host.has_peer_access(&peer).await.unwrap());
    let loaded = store
        .load_application(next.deployment)
        .await
        .unwrap()
        .unwrap();
    let (loaded, packages, _, _) = loaded.into_parts();
    let other_deployment = Uuid::new_v4();
    store
        .commit_application(
            other_deployment,
            0,
            loaded.input,
            loaded.remote_exports,
            packages,
        )
        .await
        .unwrap();
    host.shutdown().await.unwrap();
    drop((host, store));

    let store = Arc::new(RootStore::open(root, ROOT_MIGRATIONS).await.unwrap());
    let host = Host::open(
        store,
        other_deployment,
        Default::default(),
        None,
        configuration,
    )
    .await
    .unwrap();
    assert!(!host.has_peer_access(&peer).await.unwrap());
    assert!(host.list_peer_access().await.unwrap().is_empty());
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn host_opens_independent_supplied_channels() {
    let (dir, host, configuration) = logs_host().await;
    let pairing = host
        .prepare_access("test-remote-client".into())
        .await
        .unwrap();
    let epoch = host.epoch();
    let (socket, local) = local_listener(dir.path());
    let websocket = WebSocketListener::bind("127.0.0.1:0".parse().unwrap(), vec![])
        .await
        .unwrap();
    let address = websocket.local_addr().unwrap();
    let stop = CancellationToken::new();
    let mut server = tokio::spawn({
        let stop = stop.clone();
        async move { host.serve(local, Some(websocket), stop).await }
    });
    let transport: OpenChannel = Arc::new(move || {
        Box::pin(
            async move { Ok(Box::new(tokio::net::TcpStream::connect(address).await?) as Channel) },
        )
    });
    let client_id: Arc<str> = Uuid::new_v4().to_string().into();
    let bad =
        Client::connect_websocket(transport.clone(), "invalid".into(), client_id.clone(), None)
            .await;
    assert!(matches!(bad, Err(ref error) if error.contains("401")));

    let bearer: Arc<str> = pairing.credential.into();
    // A routine connect cannot accidentally activate a pending credential.
    assert!(
        Client::connect_websocket(transport.clone(), bearer.clone(), client_id.clone(), None)
            .await
            .is_err()
    );
    let opener = websocket::channel_opener(transport.clone(), bearer.clone());
    Client::finalize_access(opener, client_id.clone(), &pairing.root_id, None)
        .await
        .unwrap();
    assert!(
        Client::connect_websocket(
            transport.clone(),
            bearer.clone(),
            client_id.clone(),
            Some(Uuid::new_v4())
        )
        .await
        .is_err()
    );
    let mut client = Client::connect_websocket(transport, bearer, client_id, None)
        .await
        .unwrap();
    assert_eq!(client.epoch(), epoch);
    assert_eq!(client.source().state_domain, pairing.root_id);
    for rejected in [
        client.quit().await,
        client.quit_ephemeral().await,
        client.publication().await.map(|_| ()),
        client
            .configure(
                client.source().clone(),
                configuration.clone(),
                configuration,
            )
            .await,
    ] {
        assert_eq!(
            rejected.unwrap_err(),
            "Host control requires the local owner"
        );
    }
    read_logs_on_independent_channels(&client).await;
    client.close().await.unwrap();
    let status = Client::status(&socket, Some(epoch)).await.unwrap();
    assert!(!status.closing && !status.closed);
    assert_eq!(status.sessions, 0);

    let opener: OpenChannel = Arc::new({
        let socket = socket.clone();
        move || {
            let socket = socket.clone();
            Box::pin(async move {
                Ok(Box::new(
                    maka_host_runtime::ipc::connect(&socket)
                        .await
                        .map_err(io::Error::other)?,
                ) as Channel)
            })
        }
    });
    let mut supplied = Client::connect_on(opener, Some(epoch), None).await.unwrap();
    assert_eq!(supplied.epoch(), epoch);
    supplied.publication().await.unwrap();
    read_logs_on_independent_channels(&supplied).await;
    supplied.quit_ephemeral().await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), &mut server)
        .await
        .expect("the last local owner can quit an ephemeral Host")
        .unwrap()
        .unwrap();
}

fn local_listener(dir: &std::path::Path) -> (std::path::PathBuf, LocalListener) {
    #[cfg(unix)]
    let socket = dir.join("host.sock");
    #[cfg(windows)]
    let socket = {
        let _ = dir;
        std::path::PathBuf::from(format!(r"\\.\pipe\maka-remote-test-{}", Uuid::new_v4()))
    };
    let listener = LocalListener::bind(&socket).unwrap();
    (socket, listener)
}

fn read_call(client: &Client) -> impl Future<Output = Result<LocalCall, String>> + use<> {
    client.call(
        "hostLogs",
        "read".into(),
        json!({"position":{"kind":"tail"}}),
        Default::default(),
    )
}

async fn finish_log_read(mut call: LocalCall) {
    call.start().await.unwrap();
    match call.receive().await.unwrap() {
        Reply::Finished { result, cleanup } => {
            cleanup.unwrap();
            let page: maka_host_runtime::logs::HostLogPage =
                serde_json::from_value(result.unwrap()).unwrap();
            assert_eq!(page, maka_host_runtime::logs::HostLogPage::Missing);
        }
        _ => panic!("HostLogs.read did not finish"),
    }
    call.close().await.unwrap();
}

async fn read_logs_on_independent_channels(client: &Client) {
    let read = || async { finish_log_read(read_call(client).await.unwrap()).await };
    tokio::join!(read(), read());
}

type PeerSender = mpsc::Sender<AuthenticatedPeerStream>;

async fn peer_channel(sender: &PeerSender, peer_id: PeerId) -> io::Result<Channel> {
    let (client, stream) = tokio::io::duplex(64 * 1024);
    sender
        .send(AuthenticatedPeerStream {
            peer_id,
            stream: Box::new(stream),
        })
        .await
        .map_err(io::Error::other)?;
    Ok(Box::new(client))
}

fn peer_opener(sender: &PeerSender, peer: &PeerId) -> OpenChannel {
    let sender = sender.downgrade();
    let peer = peer.clone();
    Arc::new(move || {
        let sender = sender.upgrade();
        let peer = peer.clone();
        Box::pin(async move {
            let sender = sender.ok_or(io::ErrorKind::BrokenPipe)?;
            peer_channel(&sender, peer).await
        })
    })
}

async fn opening(
    open: &OpenChannel,
    request: Request,
    client_instance: Option<String>,
) -> wire::Reader<Channel> {
    let mut stream = open().await.unwrap();
    wire::write(
        &mut stream,
        &Opening {
            version: VERSION,
            epoch: None,
            client_instance,
            request,
        },
    )
    .await
    .unwrap();
    wire::Reader::new(stream)
}

async fn assert_peer_closed(mut stream: impl tokio::io::AsyncRead + Unpin) {
    let bytes = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut [0]))
        .await
        .expect("Host did not close the peer stream")
        .unwrap();
    assert_eq!(
        bytes, 0,
        "Host sent an unexpected response instead of closing"
    );
}

async fn assert_peer_revoked(mut stream: wire::Reader<Channel>) {
    let response = tokio::time::timeout(Duration::from_secs(5), stream.read::<Response>())
        .await
        .expect("Host did not report revoked peer access")
        .unwrap();
    assert!(matches!(response, Response::PeerAccessRevoked));
    assert_peer_closed(stream.inner).await;
}

async fn assert_rejected(mut stream: wire::Reader<Channel>) {
    assert!(
        tokio::time::timeout(Duration::from_secs(5), stream.read::<Response>())
            .await
            .expect("Host did not reject the opening")
            .is_err()
    );
}

async fn wait_for_server(server: tokio::task::JoinHandle<Result<(), String>>) {
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("Host did not finish serving")
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn oversized_native_opening_is_rejected_without_waiting_for_its_body() {
    let (_dir, host, _) = logs_host().await;
    let (sender, ingress) = mpsc::channel(1);
    let server = tokio::spawn(async move {
        host.serve_peer_streams(ingress, CancellationToken::new())
            .await
    });

    // No body means there is no Opening to identify. A reader without the
    // bound would wait for more bytes until the Host handshake timeout.
    let mut stream = peer_channel(&sender, PeerId::new("unpaired".into()).unwrap())
        .await
        .unwrap();
    stream.write_u32(64 * 1024 + 1).await.unwrap();
    assert_peer_closed(stream).await;
    drop(sender);
    wait_for_server(server).await;
}

#[tokio::test]
async fn native_peers_can_call_but_cannot_control_the_host_and_are_revocable() {
    let (_dir, host, configuration) = logs_host().await;
    let peer = PeerId::new("transport-key".into()).unwrap();
    let ungranted = PeerId::new("another-transport-key".into()).unwrap();
    host.grant_peer_access(peer.clone()).await.unwrap();
    let mut revoked = host.subscribe_revoked_peers();
    let (sender, ingress) = mpsc::channel(4);
    let cancel = CancellationToken::new();
    let server = tokio::spawn({
        let host = host.clone();
        let cancel = cancel.clone();
        async move { host.serve_peer_streams(ingress, cancel).await }
    });
    let open = peer_opener(&sender, &peer);
    let outsider = peer_opener(&sender, &ungranted);
    assert!(
        Client::connect_authenticated_peer(outsider.clone(), None)
            .await
            .is_err()
    );
    assert!(
        Client::status_channel(outsider().await.unwrap(), None)
            .await
            .is_err()
    );

    let mut client = Client::connect_authenticated_peer(open.clone(), None)
        .await
        .unwrap();
    let mut raw_anchor = opening(&open, Request::Connect, None).await;
    let Response::Connected(connected) = raw_anchor.read().await.unwrap() else {
        panic!("native anchor did not connect");
    };
    let ((), status) = tokio::join!(read_logs_on_independent_channels(&client), async {
        Client::status_channel(open().await.unwrap(), Some(client.epoch()))
            .await
            .unwrap()
    });
    assert_eq!(status.epoch, host.epoch());
    assert_eq!(status.sessions, 2);

    for request in [
        Request::PrepareAccess {
            principal: "forbidden".into(),
        },
        Request::RevokeAccess {
            credential: "forbidden".into(),
        },
        Request::Configure {
            source: client.source().clone(),
            previous: configuration.clone(),
            configuration,
        },
        Request::IdleStatus {
            allow_observations: true,
        },
        Request::Retire {
            interrupt: true,
            allow_idle_connections: true,
            refuse_active_sessions: false,
            allow_observations: false,
        },
        Request::Quit {
            session: connected.session,
            ephemeral_only: false,
        },
        Request::Publication {
            include_authorized_methods: false,
        },
    ] {
        assert_peer_closed(opening(&open, request, None).await.inner).await;
    }
    // Leave a call stream waiting for its first RPC frame, as well as two anchors.
    let call = client.open_call_channel().await.unwrap();
    assert!(host.revoke_peer_access(peer.clone()).await.unwrap());
    assert_eq!(revoked.try_recv().unwrap(), peer);
    assert_peer_revoked(opening(&open, Request::Connect, None).await).await;
    assert!(
        Client::status_channel(open().await.unwrap(), None)
            .await
            .is_err()
    );
    assert_peer_closed(call).await;
    assert_peer_revoked(raw_anchor).await;
    assert!(client.refresh().await.is_err());
    cancel.cancel();
    wait_for_server(server).await;
}

#[tokio::test]
async fn revocation_drains_when_the_peer_never_reads_its_anchor() {
    let (_dir, host, _) = logs_host().await;
    let peer = PeerId::new("unreading-peer".into()).unwrap();
    host.grant_peer_access(peer.clone()).await.unwrap();
    let (sender, ingress) = mpsc::channel(1);
    let cancel = CancellationToken::new();
    let server = tokio::spawn({
        let host = host.clone();
        let cancel = cancel.clone();
        async move { host.serve_peer_streams(ingress, cancel).await }
    });

    // Connected fills this tiny send buffer. Keep the peer alive without
    // reading even one byte, so the revocation frame cannot fit either.
    let (mut anchor, host_stream) = tokio::io::duplex(32);
    sender
        .send(AuthenticatedPeerStream {
            peer_id: peer.clone(),
            stream: Box::new(host_stream),
        })
        .await
        .unwrap();
    wire::write(
        &mut anchor,
        &Opening {
            version: VERSION,
            epoch: None,
            client_instance: None,
            request: Request::Connect,
        },
    )
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while host.status().sessions != 1 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("Host did not admit the anchor");
    assert!(host.revoke_peer_access(peer).await.unwrap());
    tokio::time::timeout(Duration::from_secs(2), async {
        while host.status().sessions != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("unreading peer held up session cleanup");

    drop(anchor);
    cancel.cancel();
    wait_for_server(server).await;
}

#[tokio::test]
async fn narrowing_publication_fences_old_peers_and_leaves_idempotent_configure_alone() {
    let (dir, host, configuration) = logs_host().await;
    let peer = PeerId::new("transport-key".into()).unwrap();
    let other = PeerId::new("other-transport-key".into()).unwrap();
    host.grant_peer_access(peer.clone()).await.unwrap();
    host.grant_peer_access(other.clone()).await.unwrap();
    let mut revoked = host.subscribe_revoked_peers();

    let (socket, local) = local_listener(dir.path());
    let (sender, ingress) = mpsc::channel(4);
    let cancel = CancellationToken::new();
    let server = tokio::spawn({
        let host = host.clone();
        let cancel = cancel.clone();
        async move {
            host.serve_with_peers(local, None, Some(ingress), cancel)
                .await
        }
    });
    let open = peer_opener(&sender, &peer);
    let old = Client::connect_authenticated_peer(open.clone(), None)
        .await
        .unwrap();
    let duplicate = Client::connect_authenticated_peer(open.clone(), None)
        .await
        .unwrap();
    let other_anchor = Client::connect_authenticated_peer(peer_opener(&sender, &other), None)
        .await
        .unwrap();
    let mut owner = Client::connect(&socket, None).await.unwrap();
    let source = owner.publication().await.unwrap().source;

    owner
        .configure(source.clone(), configuration.clone(), configuration.clone())
        .await
        .unwrap();
    assert!(matches!(
        revoked.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
    read_logs_on_independent_channels(&old).await;

    let mut inert = read_call(&old).await.unwrap();
    let old_opener = old.call_channel_opener().unwrap();
    let mut narrowed = configuration.clone();
    let Configuration::PublicHost { endpoints, .. } = &mut narrowed;
    assert!(
        endpoints
            .get_mut("hostLogs")
            .unwrap()
            .grant
            .methods
            .remove("read")
    );
    owner
        .configure(source.clone(), configuration.clone(), narrowed.clone())
        .await
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(5), inert.start())
            .await
            .expect("stale inert call was not fenced")
            .is_err()
    );
    // One notification per peer, even with multiple sessions and a subscriber
    // that has not polled while the entire batch was published.
    assert_eq!(
        BTreeSet::from([revoked.try_recv().unwrap(), revoked.try_recv().unwrap()]),
        BTreeSet::from([peer, other]),
    );
    assert!(matches!(
        revoked.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
    let devices = Client::list_peer_access(&socket, host.epoch())
        .await
        .unwrap();
    assert_eq!(devices.len(), 2);
    assert!(old_opener.open().await.is_err());
    let mut fresh = Client::connect_authenticated_peer(open.clone(), None)
        .await
        .unwrap();
    let mut removed_method = read_call(&fresh).await.unwrap();
    assert_eq!(
        removed_method.start().await.unwrap_err(),
        "Application method is not granted"
    );

    owner
        .configure(source.clone(), configuration.clone(), narrowed.clone())
        .await
        .unwrap();
    fresh.refresh().await.unwrap();
    assert!(matches!(
        revoked.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));

    drop((old, duplicate, other_anchor));
    fresh.close().await.unwrap();
    owner
        .configure(source, narrowed, configuration)
        .await
        .unwrap();
    let mut restored = Client::connect_authenticated_peer(open, None)
        .await
        .unwrap();
    finish_log_read(read_call(&restored).await.unwrap()).await;
    restored.close().await.unwrap();

    owner.close().await.unwrap();
    cancel.cancel();
    wait_for_server(server).await;
}

#[tokio::test]
async fn peer_only_eof_drains_a_call_whose_handshake_has_not_started() {
    let (_dir, host, _) = logs_host().await;
    let peer = PeerId::new("transport-key".into()).unwrap();
    host.grant_peer_access(peer.clone()).await.unwrap();
    let (sender, ingress) = mpsc::channel(1);
    let server = tokio::spawn(async move {
        host.serve_peer_streams(ingress, CancellationToken::new())
            .await
    });

    // Control exactly when the client gets each stream, not how the server
    // schedules its handshake task.
    let (handoff, streams) = mpsc::channel::<Channel>(1);
    let streams = Arc::new(tokio::sync::Mutex::new(streams));
    let open: OpenChannel = Arc::new(move || {
        let streams = streams.clone();
        Box::pin(async move { Ok(streams.lock().await.recv().await.unwrap()) })
    });
    handoff
        .send(peer_channel(&sender, peer.clone()).await.unwrap())
        .await
        .unwrap();
    let mut client = Client::connect_authenticated_peer(open, None)
        .await
        .unwrap();

    let last = peer_channel(&sender, peer).await.unwrap();
    drop(sender);
    handoff.send(last).await.unwrap();
    finish_log_read(read_call(&client).await.unwrap()).await;
    client.close().await.unwrap();
    wait_for_server(server).await;
}

#[tokio::test]
async fn peer_only_cancel_interrupts_eof_drain_with_an_open_anchor() {
    let (_dir, host, _) = logs_host().await;
    let peer = PeerId::new("transport-key".into()).unwrap();
    host.grant_peer_access(peer.clone()).await.unwrap();
    let (sender, ingress) = mpsc::channel(1);
    let open = peer_opener(&sender, &peer);
    let cancel = CancellationToken::new();
    let serving = host.serve_peer_streams(ingress, cancel.clone());
    tokio::pin!(serving);
    let anchor = tokio::select! {
        result = &mut serving => panic!("Host stopped before connect: {result:?}"),
        anchor = async {
            let mut anchor = opening(&open, Request::Connect, None).await;
            assert!(matches!(anchor.read::<Response>().await.unwrap(), Response::Connected(_)));
            anchor
        } => anchor,
    };
    drop(sender);
    // Drive the server past EOF, while the live anchor still prevents it draining.
    assert!(futures_util::poll!(&mut serving).is_pending());
    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(5), serving)
        .await
        .expect("cancel did not interrupt EOF drain")
        .unwrap();
    assert_peer_closed(anchor.inner).await;
}

#[tokio::test]
async fn websocket_and_native_principals_are_isolated_and_ingress_eof_keeps_other_listeners_live() {
    let (dir, host, _) = logs_host().await;
    let peer = PeerId::new("same-identity-string".into()).unwrap();
    let wrong_peer = PeerId::new("different-transport-key".into()).unwrap();
    host.grant_peer_access(peer.clone()).await.unwrap();
    let pairing = host.prepare_access("websocket".into()).await.unwrap();
    let websocket = WebSocketListener::bind("127.0.0.1:0".parse().unwrap(), vec![])
        .await
        .unwrap();
    let address = websocket.local_addr().unwrap();
    let tcp: OpenChannel = Arc::new(move || {
        Box::pin(
            async move { Ok(Box::new(tokio::net::TcpStream::connect(address).await?) as Channel) },
        )
    });
    let ws = websocket::channel_opener(tcp, pairing.credential.into());
    let (socket, local) = local_listener(dir.path());
    let (sender, ingress) = mpsc::channel(2);
    let cancel = CancellationToken::new();
    let server = tokio::spawn({
        let cancel = cancel.clone();
        async move {
            host.serve_with_peers(local, Some(websocket), Some(ingress), cancel)
                .await
        }
    });
    let native = peer_opener(&sender, &peer);
    let wrong_native = peer_opener(&sender, &wrong_peer);
    let claimed = Some(peer.as_str().to_owned());

    assert_rejected(opening(&ws, Request::Connect, claimed.clone()).await).await;
    Client::finalize_access(ws.clone(), peer.as_str().into(), &pairing.root_id, None)
        .await
        .unwrap();
    let mut ws_anchor = opening(&ws, Request::Connect, claimed.clone()).await;
    let Response::Connected(web) = ws_anchor.read().await.unwrap() else {
        panic!("active Bearer did not establish a WebSocket session");
    };
    let mut peer_anchor = opening(&native, Request::Connect, claimed.clone()).await;
    let Response::Connected(binary) = peer_anchor.read().await.unwrap() else {
        panic!("granted identity did not establish a native session");
    };
    assert!(binary.update_supported);
    assert!(!web.update_supported);
    assert_rejected(
        opening(
            &ws,
            Request::Call {
                session: binary.session,
            },
            claimed.clone(),
        )
        .await,
    )
    .await;
    assert_peer_closed(
        opening(
            &native,
            Request::Call {
                session: web.session,
            },
            claimed.clone(),
        )
        .await
        .inner,
    )
    .await;
    assert_peer_revoked(opening(&wrong_native, Request::Connect, claimed.clone()).await).await;

    drop(sender);
    let mut local = Client::connect(&socket, None).await.unwrap();
    read_logs_on_independent_channels(&local).await;
    local.close().await.unwrap();
    let mut web_after_eof = Client::connect_on(ws, None, claimed.map(Arc::from))
        .await
        .unwrap();
    read_logs_on_independent_channels(&web_after_eof).await;
    web_after_eof.close().await.unwrap();
    // Keep peer_anchor open to ensure EOF stops accepting peers, not existing sessions.
    wire::write(peer_anchor.inner.get_mut(), &SessionControl::Refresh)
        .await
        .unwrap();
    assert!(matches!(
        peer_anchor.read::<Response>().await.unwrap(),
        Response::Refreshed(Ok(_))
    ));
    cancel.cancel();
    wait_for_server(server).await;
}

#[tokio::test]
async fn local_pairing_invite_grants_only_the_redeeming_native_peer_and_can_be_revoked() {
    use maka_host_runtime::application::host::PeerAccessSync;
    use maka_host_runtime::application::host::remote_access::PathSource;
    use maka_remote_pairing::{DeviceIdentity, RelayEndpoint, SignedPairingTicket};

    let (dir, host, configuration, store) = logs_host_with_store().await;
    host.set_native_relays(
        PathSource::ManualPublic,
        vec![RelayEndpoint {
            url: "http://127.0.0.1:3340".into(),
            quic_port: None,
            cert_sha256: None,
        }],
    )
    .unwrap();
    let host_peer_id = host.device_identity().public_key().to_string();
    let peer = PeerId::new(DeviceIdentity::generate().unwrap().public_key().to_string()).unwrap();
    let other = PeerId::new(DeviceIdentity::generate().unwrap().public_key().to_string()).unwrap();
    let legacy = host.prepare_access("websocket".into()).await.unwrap();
    let websocket = WebSocketListener::bind("127.0.0.1:0".parse().unwrap(), vec![])
        .await
        .unwrap();
    let address = websocket.local_addr().unwrap();
    let tcp: OpenChannel = Arc::new(move || {
        Box::pin(
            async move { Ok(Box::new(tokio::net::TcpStream::connect(address).await?) as Channel) },
        )
    });
    let ws = websocket::channel_opener(tcp, legacy.credential.into());
    let (socket, local) = local_listener(dir.path());
    let local_open: OpenChannel = Arc::new({
        let socket = socket.clone();
        move || {
            let socket = socket.clone();
            Box::pin(async move {
                Ok(Box::new(
                    maka_host_runtime::ipc::connect(&socket)
                        .await
                        .map_err(io::Error::other)?,
                ) as Channel)
            })
        }
    });
    let root_id = host.root_id().to_owned();
    let epoch = host.epoch();
    let mut revoked = host.subscribe_revoked_peers();
    let (sender, ingress) = mpsc::channel(4);
    let cancel = CancellationToken::new();
    let server = tokio::spawn({
        let host = host.clone();
        let cancel = cancel.clone();
        async move {
            host.serve_with_peers(local, Some(websocket), Some(ingress), cancel)
                .await
        }
    });

    let open = peer_opener(&sender, &peer);
    let outsider = peer_opener(&sender, &other);
    assert!(
        Client::connect_authenticated_peer(open.clone(), None)
            .await
            .is_err()
    );
    let now = || {
        u64::try_from(time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000).unwrap()
    };
    let options = |label: Option<&str>, ttl_secs| PeerPairingOptions {
        host_name: "Logs fixture".into(),
        label: label.map(str::to_owned),
        ttl_secs,
    };
    let prepare = |label, ttl| Client::prepare_peer_pairing(&socket, epoch, options(label, ttl));
    let invite = prepare(Some("My device"), None).await.unwrap();
    let ticket = SignedPairingTicket::parse_and_verify_uri(&invite.uri, now()).unwrap();
    let payload = ticket.payload();
    assert_eq!(payload.root_id, root_id);
    assert_eq!(payload.host_peer_id, host_peer_id);
    assert_eq!(payload.expires_at_ms, invite.expires_at_ms);
    let invite_secret = &payload.invite_secret;
    let mut denied = opening(
        &ws,
        Request::HostUpdate {
            request: update::Request::Status,
        },
        None,
    )
    .await;
    assert!(matches!(
        denied.read::<Response>().await.unwrap(),
        Response::HostUpdate(Err(_))
    ));
    let mut bridge = Client::connect_on(local_open.clone(), Some(epoch), None)
        .await
        .unwrap();
    assert!(matches!(
        bridge.host_control(Request::CanManageHost).await.unwrap(),
        Response::CanManageHost(true)
    ));
    assert!(matches!(
        bridge
            .host_control(Request::ListPeerPairings)
            .await
            .unwrap(),
        Response::PeerAccess(Ok(_))
    ));
    bridge.close().await.unwrap();
    for channel in [local_open, ws] {
        let mut result = opening(
            &channel,
            Request::RedeemPeerPairing {
                invite_secret: invite_secret.clone(),
                device_label: None,
            },
            None,
        )
        .await;
        assert!(matches!(
            result.read::<Response>().await.unwrap(),
            Response::PeerPairingReceipt(Err(ref message)) if message == "pairing requires an authenticated native peer"
        ));
    }

    let error = Client::redeem_peer_pairing(
        open.clone(),
        invite_secret.clone(),
        Some("界".repeat(43)),
        &root_id,
    )
    .await
    .unwrap_err();
    assert!(
        error.contains("device label must be at most 128 bytes"),
        "{error}"
    );

    let receipt = Client::redeem_peer_pairing(
        open.clone(),
        invite_secret.clone(),
        Some("Client label".into()),
        &root_id,
    )
    .await
    .unwrap();
    assert_eq!(receipt.peer_id, peer.as_str());
    let devices = Client::list_peer_access(&socket, epoch).await.unwrap();
    let [device] = devices.as_slice() else {
        panic!("expected exactly one paired device");
    };
    assert_eq!(device.peer_id, peer.as_str());
    assert_eq!(device.label, "My device");

    let mut connected = Client::connect_authenticated_peer(open.clone(), None)
        .await
        .unwrap();
    finish_log_read(read_call(&connected).await.unwrap()).await;
    for replay in [open.clone(), outsider.clone()] {
        assert!(
            Client::redeem_peer_pairing(replay, invite_secret.clone(), None, &root_id)
                .await
                .is_err()
        );
    }
    assert!(
        Client::connect_authenticated_peer(outsider.clone(), None)
            .await
            .is_err()
    );
    for request in [
        Request::RequestComputerPermission {
            grant: maka_agent_facts::interaction::SystemPermissionGrant::Accessibility,
        },
        Request::RemoteAccessStatus {
            invite_id: Some("invite".into()),
        },
        Request::UpdateRemoteAccess(
            maka_host_runtime::application::host::remote_access::RemoteAccessUpdate {
                enabled: false,
                relay_only: false,
                relays: Vec::new(),
            },
        ),
        Request::JoinServer(
            maka_host_runtime::application::host::remote_access::JoinServer {
                server_url: "http://127.0.0.1:3456".into(),
                server_urls: Vec::new(),
                invite: "fixture".into(),
                name: None,
                trust: maka_host_runtime::application::host::remote_access::ServerTrust::System,
                no_mirror: false,
                no_config_sync: false,
                allow_insecure_http: false,
                companion_device: None,
            },
        ),
        Request::LeaveServer,
        Request::BuiltinServerInvite(
            maka_host_runtime::application::host::remote_access::BuiltinServerInviteRequest {
                role: maka_host_runtime::application::host::remote_access::BuiltinServerInviteRole::Device,
                label: None,
                ttl_secs: 60,
                max_uses: 1,
                control: false,
                expected_instance_id: None,
            },
        ),
        Request::PreparePeerPairing(options(None, None)),
        Request::ListPeerPairings,
        Request::ListPeerAccess,
        Request::RevokePeerAccess {
            peer_id: peer.as_str().into(),
        },
        Request::SetServerDeviceAccess {
            roster_id: uuid::Uuid::nil(),
            peer_id: peer.as_str().into(),
            allowed: true,
        },
    ] {
        assert_peer_closed(opening(&open, request, None).await.inner).await;
    }

    let status = async |id: &PeerId| {
        let stream = peer_channel(&sender, id.clone()).await.unwrap();
        Client::update_channel(stream, epoch, update::Request::Status).await
    };
    assert_eq!(status(&peer).await.unwrap().current_version, "fixture");
    assert!(
        Client::revoke_peer_access(&socket, epoch, &peer)
            .await
            .unwrap()
    );
    assert_eq!(revoked.try_recv().unwrap(), peer);
    assert!(status(&peer).await.is_err());
    assert!(
        tokio::time::timeout(Duration::from_secs(5), connected.refresh())
            .await
            .unwrap()
            .is_err()
    );
    assert!(
        Client::connect_authenticated_peer(open.clone(), None)
            .await
            .is_err()
    );
    assert!(
        Client::list_peer_access(&socket, epoch)
            .await
            .unwrap()
            .is_empty()
    );

    let still_valid = prepare(None, None).await.unwrap();
    let mut owner = Client::connect(&socket, None).await.unwrap();
    let source = owner.publication().await.unwrap().source;
    let mut narrowed = configuration.clone();
    let Configuration::PublicHost { endpoints, .. } = &mut narrowed;
    endpoints
        .get_mut("hostLogs")
        .unwrap()
        .grant
        .methods
        .remove("watch");
    let loaded = store
        .load_application(source.deployment)
        .await
        .unwrap()
        .unwrap();
    let (loaded, packages, _, _) = loaded.into_parts();
    let next_source = store
        .commit_application(
            source.deployment,
            source.revision,
            loaded.input,
            loaded.remote_exports,
            packages,
        )
        .await
        .unwrap();
    assert_eq!(
        owner
            .configure(source, configuration.clone(), narrowed.clone())
            .await
            .unwrap_err(),
        "Host configuration source or persisted authority changed"
    );
    let valid_ticket = SignedPairingTicket::parse_and_verify_uri(&still_valid.uri, now()).unwrap();
    Client::redeem_peer_pairing(
        open.clone(),
        valid_ticket.payload().invite_secret.clone(),
        Some("iPhone".into()),
        &root_id,
    )
    .await
    .unwrap();

    let blocked = prepare(None, None).await.unwrap();
    let blocked_ticket = SignedPairingTicket::parse_and_verify_uri(&blocked.uri, now()).unwrap();
    let blocked_secret = &blocked_ticket.payload().invite_secret;
    owner
        .configure(next_source.clone(), configuration.clone(), narrowed.clone())
        .await
        .unwrap();
    assert!(
        Client::redeem_peer_pairing(outsider.clone(), blocked_secret.clone(), None, &root_id)
            .await
            .is_err()
    );
    owner
        .configure(next_source, narrowed, configuration)
        .await
        .unwrap();
    assert!(
        Client::redeem_peer_pairing(outsider, blocked_secret.clone(), None, &root_id)
            .await
            .is_err()
    );

    let devices = Client::list_peer_access(&socket, epoch).await.unwrap();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].peer_id, peer.as_str());

    for ttl in [0, u64::MAX] {
        assert!(prepare(None, Some(ttl)).await.is_err());
    }
    let issued_after = now();
    let short = prepare(None, Some(1)).await.unwrap();
    let short_ticket = SignedPairingTicket::parse_and_verify_uri(&short.uri, issued_after).unwrap();
    assert!((issued_after + 1_000..=now() + 1_000).contains(&short.expires_at_ms));
    while let Some(remaining) = short.expires_at_ms.checked_sub(now()) {
        if remaining == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(remaining)).await;
    }
    assert!(
        Client::redeem_peer_pairing(
            open,
            short_ticket.payload().invite_secret.clone(),
            None,
            &root_id
        )
        .await
        .is_err()
    );

    use maka_remote_pairing::directory::ServerDeviceRole;
    let undated = PeerId::new("undated-grant".into()).unwrap();
    host.grant_peer_access(undated.clone()).await.unwrap();
    let roster_id = Uuid::new_v4();
    let web = PeerId::new("web-admin".into()).unwrap();
    assert!(status(&web).await.is_err());
    assert!(
        host.apply_server_directory(
            roster_id,
            host.server_directory_generation(),
            [
                (other.clone(), ("Desktop".into(), ServerDeviceRole::Control)),
                (
                    undated.clone(),
                    ("Blocked".into(), ServerDeviceRole::Device)
                )
            ]
            .into(),
            Some(web.clone()),
            BTreeMap::new(),
            Vec::new(),
        )
        .await
        .unwrap()
    );
    let mut directory_client =
        Client::connect_authenticated_peer(peer_opener(&sender, &other), None)
            .await
            .unwrap();
    finish_log_read(read_call(&directory_client).await.unwrap()).await;
    let admin = |peer: &PeerId, enabled| Request::SetHostAdmin {
        roster_id,
        peer_id: peer.as_str().into(),
        enabled,
    };
    let can_manage = async || match directory_client
        .host_control(Request::CanManageHost)
        .await
        .unwrap()
    {
        Response::CanManageHost(allowed) => allowed,
        _ => panic!("expected management capability"),
    };
    let read_settings =
        || directory_client.host_control(Request::RemoteAccessStatus { invite_id: None });
    assert!(!can_manage().await);
    assert!(read_settings().await.is_err());
    assert!(
        directory_client
            .host_control(admin(&other, true))
            .await
            .is_err()
    );
    assert!(matches!(
        owner.host_control(admin(&undated, true)).await.unwrap(),
        Response::ServerDeviceAccessSet(Err(_))
    ));
    assert!(matches!(
        owner.host_control(admin(&other, true)).await.unwrap(),
        Response::ServerDeviceAccessSet(Ok(()))
    ));
    assert!(can_manage().await);
    let Response::RemoteAccessStatus(Ok(settings)) = read_settings().await.unwrap() else {
        panic!("expected admin to read Host settings");
    };
    assert_eq!(settings.peer_id, host_peer_id);
    assert!(
        settings
            .server_devices
            .unwrap()
            .devices
            .iter()
            .all(|device| !device.can_set_admin)
    );
    assert!(matches!(
        directory_client
            .host_control(Request::PreparePeerPairing(options(None, None)))
            .await
            .unwrap(),
        Response::PeerPairingInvite(Ok(_))
    ));
    assert!(
        directory_client
            .host_control(admin(&other, false))
            .await
            .is_err()
    );
    assert!(matches!(
        owner.host_control(admin(&other, false)).await.unwrap(),
        Response::ServerDeviceAccessSet(Ok(()))
    ));
    assert!(!can_manage().await);
    assert!(read_settings().await.is_err());
    assert!(
        directory_client
            .host_control(Request::PreparePeerPairing(options(None, None)))
            .await
            .is_err()
    );
    assert_eq!(status(&other).await.unwrap().current_version, "fixture");
    assert_eq!(status(&web).await.unwrap().current_version, "fixture");
    let grants = Client::list_peer_access(&socket, epoch).await.unwrap();
    for id in [&other, &undated] {
        let grant = grants
            .iter()
            .find(|grant| grant.peer_id == id.as_str())
            .unwrap();
        assert!(grant.created_at.is_empty());
    }

    let Response::PeerAccess(pairings) = owner
        .local_owner_control(Request::ListPeerPairings)
        .await
        .unwrap()
    else {
        panic!("expected peer access response");
    };
    let pairings = pairings.unwrap();
    let [pairing] = pairings.as_slice() else {
        panic!("expected only the manually paired device, got {pairings:?}");
    };
    assert_eq!(pairing.peer_id, peer.as_str());
    assert_eq!(pairing.label, "iPhone");
    assert!(!pairing.created_at.is_empty());
    assert_eq!(pairing.created_at, devices[0].created_at);

    assert!(status(&peer).await.is_ok());
    assert!(status(&undated).await.is_ok());
    assert!(matches!(
        owner
            .local_owner_control(Request::SetServerDeviceAccess {
                roster_id,
                peer_id: undated.as_str().into(),
                allowed: false,
            })
            .await
            .unwrap(),
        Response::ServerDeviceAccessSet(Ok(()))
    ));
    assert!(status(&undated).await.is_err());
    host.sync_peer_access(
        PeerAccessSync::Delta,
        Vec::new(),
        BTreeMap::new(),
        vec![other.clone(), web.clone()],
    )
    .await
    .unwrap();
    assert!(status(&other).await.is_err());
    assert!(status(&web).await.is_err());
    assert!(
        tokio::time::timeout(Duration::from_secs(5), directory_client.refresh())
            .await
            .unwrap()
            .is_err()
    );

    owner.close().await.unwrap();
    cancel.cancel();
    wait_for_server(server).await;
}

#[tokio::test]
async fn status_queries_wait_for_remote_access_bootstrap_without_blocking_host_status() {
    use maka_host_runtime::application::host::remote_access::{
        BuiltinServerState, BuiltinServerStatus, ConnectionStatus, ExternalServerStatus,
    };

    let (dir, host, _) = logs_host().await;
    let (socket, local) = local_listener(dir.path());
    let epoch = host.epoch();
    let control = host.remote_access_commands().unwrap();
    let cancel = CancellationToken::new();
    let server = tokio::spawn({
        let host = host.clone();
        let cancel = cancel.clone();
        async move { host.serve_with_peers(local, None, None, cancel).await }
    });

    // Unrelated Host IPC must stay responsive while remote-access bootstrap is still running.
    let host_status = Client::status(&socket, Some(epoch)).await.unwrap();
    assert_eq!(host_status.root_id, host.root_id());

    let mut builtin_query = tokio::spawn({
        let socket = socket.clone();
        async move { Client::builtin_server_status(&socket, epoch).await }
    });
    let mut remote_query = tokio::spawn({
        let socket = socket.clone();
        async move { Client::remote_access_status(&socket, epoch, None).await }
    });

    // Neither status query may race ahead of bootstrap and return default Stopped / Disabled.
    assert!(
        tokio::time::timeout(Duration::from_millis(80), &mut builtin_query)
            .await
            .is_err(),
        "builtin_server_status returned before remote-access bootstrap finished"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(80), &mut remote_query)
            .await
            .is_err(),
        "remote_access_status returned before remote-access bootstrap finished"
    );

    host.start_remote_path(
        maka_host_runtime::application::host::remote_access::PathSource::ServerDefault,
    );
    host.set_external_server_status(Some(ExternalServerStatus {
        server_url: "https://maka.example".into(),
        cert_sha256: None,
        mirror_enabled: true,
        config_sync_enabled: true,
    }));
    host.set_builtin_server_status(BuiltinServerStatus {
        state: BuiltinServerState::Running,
        server_url: Some("https://127.0.0.1:3341".into()),
        ..Default::default()
    });
    let _commands = control.into_commands();

    let builtin = tokio::time::timeout(Duration::from_secs(5), builtin_query)
        .await
        .expect("builtin_server_status did not wake after bootstrap")
        .unwrap()
        .unwrap();
    assert_eq!(builtin.state, BuiltinServerState::Running);
    assert_eq!(
        builtin.server_url.as_deref(),
        Some("https://127.0.0.1:3341")
    );

    let remote = tokio::time::timeout(Duration::from_secs(5), remote_query)
        .await
        .expect("remote_access_status did not wake after bootstrap")
        .unwrap()
        .unwrap();
    assert!(matches!(remote.status, ConnectionStatus::Starting));
    assert_eq!(
        remote
            .external_server
            .as_ref()
            .map(|s| s.server_url.as_str()),
        Some("https://maka.example")
    );

    // Subsequent status reads return immediately via the ready fast path.
    let cached = Client::builtin_server_status(&socket, epoch).await.unwrap();
    assert_eq!(cached.state, BuiltinServerState::Running);

    cancel.cancel();
    wait_for_server(server).await;
}

#[tokio::test]
async fn status_queries_unblock_when_bootstrap_aborts_or_host_closes() {
    // 1. Supervisor drops control before completing bootstrap: waiters fail cleanly.
    {
        let (dir, host, _) = logs_host().await;
        let (socket, local) = local_listener(dir.path());
        let epoch = host.epoch();
        let control = host.remote_access_commands().unwrap();
        let cancel = CancellationToken::new();
        let server = tokio::spawn({
            let host = host.clone();
            let cancel = cancel.clone();
            async move { host.serve_with_peers(local, None, None, cancel).await }
        });

        let mut query = tokio::spawn({
            let socket = socket.clone();
            async move { Client::builtin_server_status(&socket, epoch).await }
        });
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut query)
                .await
                .is_err()
        );
        drop(control);

        let err = tokio::time::timeout(Duration::from_secs(5), query)
            .await
            .expect("query hung after bootstrap handle dropped")
            .unwrap()
            .unwrap_err();
        assert!(err.contains("stopping"), "{err}");

        cancel.cancel();
        wait_for_server(server).await;
    }

    // 2. Host shuts down while a status query is waiting on bootstrap: no shutdown deadlock.
    {
        let (dir, host, _) = logs_host().await;
        let (_socket, local) = local_listener(dir.path());
        let _control = host.remote_access_commands().unwrap();
        let cancel = CancellationToken::new();
        let server = tokio::spawn({
            let host = host.clone();
            let cancel = cancel.clone();
            async move { host.serve_with_peers(local, None, None, cancel).await }
        });

        let query = host.builtin_server_status();
        tokio::pin!(query);
        assert!(
            std::future::poll_fn(|cx| std::task::Poll::Ready(query.as_mut().poll(cx)))
                .await
                .is_pending(),
            "builtin_server_status must wait until remote-access bootstrap completes"
        );
        cancel.cancel();

        let err = tokio::time::timeout(Duration::from_secs(5), query)
            .await
            .expect("query hung during Host shutdown")
            .unwrap_err();
        assert!(err.contains("closing"), "{err}");
        wait_for_server(server).await;
    }
}

#[tokio::test]
async fn pre_v82_legacy_peer_pairing_is_upgraded_in_place_by_v82_migration() {
    use maka_host_runtime::application::host::migrate_host_peer_grants;
    use sha2::Digest;

    #[derive(serde::Serialize)]
    struct PreV82NativeGrant {
        origin: Vec<Uuid>,
        consumer: Vec<Uuid>,
        provider: Vec<Uuid>,
        export: String,
        methods: BTreeSet<String>,
        recovery: bool,
    }

    #[derive(serde::Serialize)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    enum PreV82Configuration {
        PublicHost {
            endpoints: BTreeMap<String, maka_host_runtime::application::transport::HostEndpoint>,
            native: Vec<PreV82NativeGrant>,
        },
    }

    for via_explicit_migrate in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        private_directory(dir.path()).unwrap();
        let root = Arc::new(
            RootOwner::create(
                &dir.path().join("root"),
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .unwrap(),
        );
        let pre_v82: Vec<_> = ROOT_MIGRATIONS
            .iter()
            .filter(|m| m.version < 82)
            .copied()
            .collect();
        let store = Arc::new(RootStore::open(root.clone(), &pre_v82).await.unwrap());
        let contract = logs::contract();
        let logs_pkg = package(
            "test.logs",
            json!({
                "implementation":{"kind":"native","implementation":logs::HOST_LOGS},
                "configuration":{"type":"object"},"imports":{},
                "exports":{"HostLogs":{"contract":contract,"availability":"required"}}
            }),
        );
        let gateway_pkg = package(
            "test.gateway",
            json!({
                "implementation":{"kind":"native","implementation":GATEWAY},
                "configuration":{"type":"object"},"exports":{},
                "imports":{"hostLogs":{"contract":contract,"cardinality":{"kind":"one"}}}
            }),
        );
        let consumer = Uuid::new_v4();
        let deployment = Uuid::new_v4();
        let source = store
            .commit_application(
                deployment,
                0,
                serde_json::from_value(json!({"instances":{
                    "logs":{"key":Uuid::new_v4(),"package":{"source":"pinned","package":logs_pkg.application_ref()},"usePackage":"host"},
                    "gateway":{"key":consumer,"package":{"source":"pinned","package":gateway_pkg.application_ref()},"usePackage":"host",
                        "bindings":{"hostLogs":[{"kind":"instance","path":["logs"],"export":"HostLogs"}]}}
                }}))
                .unwrap(),
                vec![],
                vec![logs_pkg, gateway_pkg],
            )
            .await
            .unwrap();

        let endpoints: BTreeMap<String, maka_host_runtime::application::transport::HostEndpoint> =
            serde_json::from_value(json!({
                "hostLogs":{"consumer":[consumer],"import":"hostLogs","grant":{"methods":["read","watch"],"recovery":false}}
            }))
            .unwrap();
        let legacy_config = PreV82Configuration::PublicHost {
            endpoints,
            native: vec![PreV82NativeGrant {
                origin: vec![consumer],
                consumer: vec![consumer],
                provider: vec![Uuid::new_v4()],
                export: "HostLogs".into(),
                methods: BTreeSet::from(["read".into()]),
                recovery: false,
            }],
        };
        let legacy_grant = format!(
            "application.owner:{}",
            hex::encode(sha2::Sha256::digest(
                serde_json::to_vec(&(&source, &legacy_config)).unwrap()
            ))
        );
        store
            .select_committed_application_launch(
                source.clone(),
                serde_json::to_value(&legacy_config).unwrap(),
            )
            .await
            .unwrap();
        store.drain().await;

        let valid_peer = PeerId::new("valid-legacy-peer".into()).unwrap();
        let obsolete_peer = PeerId::new("obsolete-legacy-peer".into()).unwrap();
        let settings = maka_config::ConfigurationStore::for_root(root.clone())
            .await
            .unwrap();
        settings
            .grant_host_peer_access(valid_peer.clone(), legacy_grant)
            .await
            .unwrap();
        settings
            .grant_host_peer_access(
                obsolete_peer.clone(),
                format!("application.owner:{}", "0".repeat(64)),
            )
            .await
            .unwrap();
        settings.close().await.unwrap();

        // Cold upgrade to current schema (v82 upgrades host_peer_access in place).
        let upgraded = Arc::new(
            RootStore::open(root.clone(), ROOT_MIGRATIONS)
                .await
                .unwrap(),
        );
        let launch = upgraded.application_launch().await.unwrap().unwrap();
        assert!(launch.configuration.get("native").is_none());
        let current_config: Configuration = serde_json::from_value(launch.configuration).unwrap();

        if via_explicit_migrate {
            migrate_host_peer_grants(&upgraded, &source, &current_config)
                .await
                .unwrap();
        }

        let host = Host::open_with_options(
            upgraded.clone(),
            deployment,
            Default::default(),
            None,
            current_config,
            Options {
                lifecycle_mode: LifecycleMode::Ephemeral,
                ..Options::default()
            },
        )
        .await
        .unwrap();
        let devices = host.list_peer_access().await.unwrap();
        assert_eq!(
            devices
                .iter()
                .map(|d| d.peer_id.as_str())
                .collect::<Vec<_>>(),
            vec![valid_peer.as_str()],
            "valid legacy pairing must be upgraded in place by v82 while obsolete pairings are pruned (via_explicit_migrate={via_explicit_migrate})"
        );
        host.shutdown().await.unwrap();
        upgraded.drain().await;
    }
}

#[tokio::test]
async fn stale_registration_epoch_returns_binding_retired_and_recovers_after_refresh() {
    let (dir, host, _configuration, store) = logs_host_with_store().await;
    let (socket, local) = local_listener(dir.path());
    let cancel = CancellationToken::new();
    let server = tokio::spawn({
        let host = host.clone();
        let cancel = cancel.clone();
        async move { host.serve_with_peers(local, None, None, cancel).await }
    });

    let mut client = Client::connect(&socket, None).await.unwrap();
    let initial_epoch = client
        .catalogue()
        .describe("hostLogs")
        .unwrap()
        .registration_epoch
        .expect("hostLogs endpoint should have an initial registration epoch");
    finish_log_read(read_call(&client).await.unwrap()).await;

    // Capture a call carrying the pre-reload registration epoch before updating the service.
    let mut stale_call = read_call(&client).await.unwrap();

    let source = client.publication().await.unwrap().source;
    let loaded = store
        .load_application(source.deployment)
        .await
        .unwrap()
        .unwrap();
    let (mut loaded, mut packages, _, _) = loaded.into_parts();
    let logs_v2 = Package::new(BTreeMap::from([(
        "maka.extension.json".into(),
        serde_json::to_vec(&json!({
            "schemaVersion": 1,
            "id": "test.logs",
            "description": "reloaded",
            "application": {
                "host": {
                    "implementation": {"kind": "native", "implementation": logs::HOST_LOGS},
                    "configuration": {"type": "object"},
                    "imports": {},
                    "exports": {"HostLogs": {"contract": logs::contract(), "availability": "required"}}
                }
            }
        }))
        .unwrap(),
    )]))
    .unwrap();
    loaded
        .input
        .instances
        .get_mut("logs")
        .expect("logs instance")
        .package = maka_plugin_core::package::PackageSelection::Pinned {
        package: logs_v2.application_ref(),
    };
    packages.push(logs_v2);
    store
        .commit_application(
            source.deployment,
            source.revision,
            loaded.input,
            loaded.remote_exports,
            packages,
        )
        .await
        .unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        client.refresh().await.unwrap();
        let refreshed_epoch = client
            .catalogue()
            .describe("hostLogs")
            .unwrap()
            .registration_epoch;
        if refreshed_epoch.is_some() && refreshed_epoch != Some(initial_epoch) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "hostLogs registration_epoch did not advance after package reload: initial={initial_epoch}, current={refreshed_epoch:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    assert_eq!(
        stale_call.start().await.unwrap_err(),
        "original Host registration is no longer available"
    );
    assert!(stale_call.binding_retired());
    stale_call.close().await.unwrap();

    finish_log_read(read_call(&client).await.unwrap()).await;

    client.close().await.unwrap();
    cancel.cancel();
    wait_for_server(server).await;
}

#[tokio::test]
async fn ephemeral_quit_stops_host_even_with_connected_remote_peer() {
    let (dir, host, _configuration) = logs_host().await;
    let peer = PeerId::new("remote-fleet-peer".into()).unwrap();
    host.grant_peer_access(peer.clone()).await.unwrap();

    let (socket, local) = local_listener(dir.path());
    let (sender, ingress) = mpsc::channel(8);
    let cancel = CancellationToken::new();
    let server = tokio::spawn({
        let host = host.clone();
        let cancel = cancel.clone();
        async move {
            host.serve_with_peers(local, None, Some(ingress), cancel)
                .await
        }
    });

    // Connect a remote authenticated peer (simulating another computer's Fleet connection)
    // alongside two local clients.
    let mut remote_anchor = opening(
        &peer_opener(&sender, &peer),
        Request::Connect,
        Some("mac-fleet".into()),
    )
    .await;
    let connected = remote_anchor.read::<Response>().await.unwrap();
    assert!(matches!(connected, Response::Connected(_)));

    // Remote peers cannot claim an internal Host session.
    assert_rejected(opening(&peer_opener(&sender, &peer), Request::ConnectInternal, None).await)
        .await;

    let _internal_sync = Client::connect_internal(&socket, host.epoch())
        .await
        .unwrap();
    let mut local_a = Client::connect(&socket, None).await.unwrap();
    let mut local_b = Client::connect(&socket, None).await.unwrap();

    // First local client quitting must keep the ephemeral Host running while another
    // external local client remains connected.
    local_a.quit_ephemeral().await.unwrap();
    let status = Client::status(&socket, Some(host.epoch())).await.unwrap();
    assert!(!status.closing && !status.closed);
    assert_eq!(status.sessions, 3);

    // Last external local client quitting must stop the ephemeral Host on a single
    // Quit even when both a Host-internal sync session and a remote peer remain open,
    // and close the remote peer cleanly without falsely reporting revocation.
    local_b.quit_ephemeral().await.unwrap();
    wait_for_server(server).await;
    assert_peer_closed(remote_anchor.inner).await;
}

#[tokio::test]
async fn service_host_stays_alive_on_ephemeral_quit_with_remote_peer() {
    let (dir, ephemeral_host, configuration, store) = logs_host_with_store().await;
    let root = store.owned_root().unwrap();
    let deployment = ephemeral_host.source().deployment;
    ephemeral_host.shutdown().await.unwrap();
    drop((ephemeral_host, store));

    let store = Arc::new(RootStore::open(root, ROOT_MIGRATIONS).await.unwrap());
    let host = Host::open(store, deployment, Default::default(), None, configuration)
        .await
        .unwrap();
    let peer = PeerId::new("remote-fleet-peer".into()).unwrap();
    host.grant_peer_access(peer.clone()).await.unwrap();

    let (socket, local) = local_listener(dir.path());
    let (sender, ingress) = mpsc::channel(8);
    let cancel = CancellationToken::new();
    let server = tokio::spawn({
        let host = host.clone();
        let cancel = cancel.clone();
        async move {
            host.serve_with_peers(local, None, Some(ingress), cancel)
                .await
        }
    });

    let remote_peer = Client::connect_authenticated_peer(peer_opener(&sender, &peer), None)
        .await
        .unwrap();
    let mut local_desktop = Client::connect(&socket, None).await.unwrap();

    local_desktop.quit_ephemeral().await.unwrap();
    let status = Client::status(&socket, Some(host.epoch())).await.unwrap();
    assert!(!status.closing && !status.closed);
    assert_eq!(status.sessions, 1);
    read_logs_on_independent_channels(&remote_peer).await;

    drop(remote_peer);
    cancel.cancel();
    wait_for_server(server).await;
}

#[tokio::test]
async fn local_owner_watch_inbound_peers_receives_authorized_peer_notifications() {
    let (dir, host, _configuration, _store) = logs_host_with_store().await;
    let (socket, local) = local_listener(dir.path());
    let cancel = CancellationToken::new();
    let server = tokio::spawn({
        let host = host.clone();
        let cancel = cancel.clone();
        async move { host.serve_with_peers(local, None, None, cancel).await }
    });

    let local_desktop = Client::connect(&socket, None).await.unwrap();
    let mut watcher = local_desktop.watch_inbound_peers().await.unwrap();

    // Yield briefly so the Host registers its broadcast receiver before sending.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let peer = PeerId::new("a".repeat(64)).unwrap();
    host.notify_inbound_peer_connected(&peer);

    let observed = tokio::time::timeout(std::time::Duration::from_secs(3), watcher.next())
        .await
        .expect("inbound peer notification timed out")
        .unwrap();
    assert_eq!(observed.as_deref(), Some(peer.as_str()));

    drop(watcher);
    drop(local_desktop);
    cancel.cancel();
    wait_for_server(server).await;
}
