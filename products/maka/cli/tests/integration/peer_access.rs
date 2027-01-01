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

use crate::host_support as fixture;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};

use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, RelayUrl, SecretKey, endpoint::presets};
use iroh_relay::server::{RelayConfig, Server, ServerConfig};
use maka_event_log::{
    ROOT_MIGRATIONS,
    root::{ROOT_MARKER, RootNamespaces, RootOwner},
    root_store::RootStore,
};
use maka_host_runtime::application::host::remote_access::PathSource;
use maka_host_runtime::{
    application::{
        host::{
            AuthenticatedPeerStream, Channel, Client, Configuration, Host, OpenChannel, PeerId,
        },
        logs,
        transport::GATEWAY,
    },
    ipc::LocalListener,
};
use maka_packages::Package;
use maka_remote_client::{PendingPairing, SavedHosts};
use maka_remote_pairing::{
    DeviceIdentity, HOST_IDENTITY_FILE, RelayEndpoint, SAS_EXPORTER_LABEL, SignedPairingTicket,
    default_host_name, derive_handshake_sas, parse_peer_id,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs, io,
    process::Output,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{io::join, sync::mpsc, time::timeout};
use tokio_util::sync::CancellationToken;

const ALPN: &[u8] = b"maka/host/v1";

// The published iOS v1 decoder rejects extra fields before checking the signature.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LegacyTicket {
    version: u8,
    root_id: String,
    host_name: String,
    host_peer_id: String,
    relays: Vec<RelayEndpoint>,
    #[serde(default)]
    direct_endpoints: Vec<String>,
    invite_id: String,
    invite_secret: String,
    expires_at_ms: u64,
}

fn legacy_ticket_payload(uri: &str) -> LegacyTicket {
    let envelope = URL_SAFE_NO_PAD
        .decode(uri.strip_prefix("maka://pair/v1?payload=").unwrap())
        .unwrap();
    let envelope: Value = serde_json::from_slice(&envelope).unwrap();
    let signed_bytes = URL_SAFE_NO_PAD
        .decode(envelope["payload"].as_str().unwrap())
        .unwrap();
    serde_json::from_slice(&signed_bytes).expect("new invitations must decode on a v1-only iPhone")
}

pub(super) async fn open_host(sandbox: &fixture::Sandbox) -> Arc<Host> {
    let path = sandbox.root.clone();
    let root = tokio::task::spawn_blocking(move || {
        RootOwner::create(&path, &RootNamespaces::for_current_account().unwrap()).unwrap()
    })
    .await
    .unwrap();
    let store = Arc::new(
        RootStore::open(Arc::new(root), ROOT_MIGRATIONS)
            .await
            .unwrap(),
    );
    open_stored_host(store).await
}

pub(super) async fn open_stored_host(store: Arc<RootStore>) -> Arc<Host> {
    let package = |id: &str, host: Value| {
        Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({"schemaVersion":1,"id":id,"application":{"host":host}}))
                .unwrap(),
        )]))
        .unwrap()
    };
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
    let id = uuid::Uuid::new_v4;
    let (deployment, consumer) = (id(), id());
    let source = store
        .commit_application(
            deployment, 0,
            serde_json::from_value(json!({"instances":{
                "logs":{"key":id(),"package":{"source":"pinned","package":logs.application_ref()},"usePackage":"host"},
                "gateway":{"key":consumer,"package":{"source":"pinned","package":gateway.application_ref()},"usePackage":"host",
                    "bindings":{"hostLogs":[{"kind":"instance","path":["logs"],"export":"HostLogs"}]}}
            }})).unwrap(),
            vec![], vec![logs, gateway],
        )
        .await
        .unwrap();
    let configuration = Configuration::PublicHost {
        endpoints: serde_json::from_value(json!({
            "hostLogs":{"consumer":[consumer],"import":"hostLogs","grant":{"methods":["read"],"recovery":false}}
        })).unwrap(),
        product_methods: Default::default(),
    };
    store
        .select_committed_application_launch(source, serde_json::to_value(&configuration).unwrap())
        .await
        .unwrap();
    Host::open(store, deployment, Default::default(), None, configuration)
        .await
        .unwrap()
}

fn json_output(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn relay_only(identity: &DeviceIdentity, url: RelayUrl) -> iroh::endpoint::Builder {
    Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::from_bytes(identity.secret_bytes()))
        .relay_mode(RelayMode::Custom(url.into()))
        .clear_ip_transports()
}

#[tokio::test]
async fn host_access_invite_redeems_over_the_running_hosts_advertised_relay() {
    timeout(Duration::from_secs(45), async {
        let sandbox = fixture::Sandbox::new().await.unwrap();
        let host = open_host(&sandbox).await;
        let socket = sandbox
            .directory
            .path()
            .canonicalize()
            .unwrap()
            .join("host.sock");
        let listener = LocalListener::bind(&socket).unwrap();
        let registration = host.publish_registration(&socket, None).unwrap();
        let stop = CancellationToken::new();
        let (sender, ingress) = mpsc::channel(1);
        let server = tokio::spawn({
            let host = host.clone();
            let stop = stop.clone();
            async move {
                host.serve_with_peers(listener, None, Some(ingress), stop)
                    .await
            }
        });
        let backup = sandbox.directory.path().join("backup");
        fs::create_dir(&backup).unwrap();
        fs::copy(sandbox.root.join(ROOT_MARKER), backup.join(ROOT_MARKER)).unwrap();
        let backup_id = DeviceIdentity::load_or_create(&backup.join(HOST_IDENTITY_FILE))
            .unwrap()
            .public_key();

        let executable = crate::maka_executable();
        let command = || {
            let mut cmd = fixture::command_for(&executable, &sandbox.home, &sandbox.workspace);
            cmd.kill_on_drop(true);
            cmd
        };
        let access = |subcommand| {
            let mut cmd = command();
            cmd.args([
                "host",
                "access",
                subcommand,
                "--timeout-ms",
                "15000",
                "--root",
            ])
            .arg(&backup);
            cmd
        };
        let invite = || {
            let mut cmd = access("invite");
            cmd.args(["--host-name", "Live Host"]);
            cmd
        };
        let no_route = invite().output().await.unwrap();
        assert!(!no_route.status.success());
        let diagnostic = String::from_utf8_lossy(&no_route.stderr);
        assert!(
            diagnostic.contains("no active native relay routes"),
            "{diagnostic}"
        );

        let mut config = ServerConfig::default();
        config.relay = Some(RelayConfig::new(std::net::SocketAddr::from((
            [127, 0, 0, 1],
            0,
        ))));
        let relay = Server::spawn(config).await.unwrap();
        let route = RelayEndpoint {
            url: format!("http://{}", relay.http_addr().unwrap()),
            quic_port: None,
            cert_sha256: None,
        };
        let invalid = RelayEndpoint {
            cert_sha256: Some("ab".repeat(32)),
            ..route.clone()
        };
        assert!(
            host.set_native_relays(PathSource::ManualPublic, vec![invalid])
                .unwrap_err()
                .contains("requires https://")
        );
        let home_relay = RelayUrl::from(route.validate().unwrap().url);
        let endpoint = relay_only(host.device_identity(), home_relay)
            .alpns(vec![ALPN.to_vec()])
            .bind()
            .await
            .unwrap();
        endpoint.online().await;
        host.set_native_relays(PathSource::ManualPublic, vec![route])
            .unwrap();

        let now = u64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis(),
        )
        .unwrap();
        let invite = json_output(invite().output().await.unwrap());
        let ticket =
            SignedPairingTicket::parse_and_verify_uri(invite["uri"].as_str().unwrap(), now)
                .unwrap();
        let payload = ticket.payload();
        assert_eq!(payload.host_name, "Live Host");
        let legacy = legacy_ticket_payload(invite["uri"].as_str().unwrap());
        assert_eq!(legacy.version, 1);
        assert_eq!(
            serde_json::to_value(legacy).unwrap(),
            serde_json::to_value(payload).unwrap()
        );
        let default = json_output(access("invite").output().await.unwrap());
        let default_ticket =
            SignedPairingTicket::parse_and_verify_uri(default["uri"].as_str().unwrap(), now)
                .unwrap();
        assert_eq!(default_ticket.payload().host_name, default_host_name());

        // A newer phone can also pair against a v1-only Host endpoint. It must
        // not send a metadata query on this connection.
        let new_phone = maka_remote_client::PairingDevice::new(DeviceIdentity::generate().unwrap());
        let saved = SavedHosts::load(sandbox.directory.path().join("hosts.json")).unwrap();
        let (pending, old_host_connection) = tokio::join!(
            PendingPairing::begin(
                &new_phone,
                default["uri"].as_str().unwrap(),
                now,
                None,
                &saved
            ),
            async { endpoint.accept().await.unwrap().await.unwrap() },
        );
        let pending = pending.unwrap();
        assert_eq!(pending.platform(), None);
        assert_eq!(old_host_connection.alpn(), ALPN);
        drop(pending);
        drop(old_host_connection);

        let host_key = parse_peer_id(&payload.host_peer_id).unwrap();
        assert_eq!(host_key, host.device_identity().public_key());
        assert_ne!(host_key, backup_id);
        let [advertised] = payload.relays.as_slice() else {
            panic!("expected exactly one active relay route");
        };
        let relay_url = RelayUrl::from(advertised.validate().unwrap().url);
        let host_id = EndpointId::from_bytes(host_key.as_bytes()).unwrap();
        let device = DeviceIdentity::generate().unwrap();
        let peer = relay_only(&device, relay_url.clone()).bind().await.unwrap();
        let (dialed, accepted) = tokio::join!(
            peer.connect(EndpointAddr::new(host_id).with_relay_url(relay_url), ALPN),
            async { endpoint.accept().await.unwrap().await.unwrap() },
        );
        let dialed = dialed.unwrap();
        assert_eq!(dialed.remote_id(), host_id);
        let client_key = parse_peer_id(&accepted.remote_id().to_string()).unwrap();
        assert_eq!(client_key, device.public_key());
        let sas = |conn: &iroh::endpoint::Connection| {
            let mut exporter = [0; 32];
            conn.export_keying_material(&mut exporter, SAS_EXPORTER_LABEL, b"")
                .unwrap();
            derive_handshake_sas(&host_key, &client_key, &exporter)
        };
        assert_eq!(sas(&dialed), sas(&accepted));

        let open: OpenChannel = Arc::new(move || {
            let conn = dialed.clone();
            Box::pin(async move {
                let (send, recv) = conn.open_bi().await.map_err(io::Error::other)?;
                Ok(Box::new(join(recv, send)) as Channel)
            })
        });
        let (receipt, ()) = tokio::join!(
            Client::redeem_peer_pairing(
                open,
                payload.invite_secret.clone(),
                Some("Laptop".into()),
                &payload.root_id
            ),
            async {
                let (send, recv) = accepted.accept_bi().await.unwrap();
                sender
                    .send(AuthenticatedPeerStream {
                        peer_id: PeerId::new(client_key.to_string()).unwrap(),
                        stream: Box::new(join(recv, send)),
                    })
                    .await
                    .unwrap();
            },
        );
        let receipt = receipt.unwrap();
        assert_eq!(receipt.peer_id, client_key.to_string());
        let peers = json_output(access("peers").output().await.unwrap());
        let [listed] = peers.as_array().unwrap().as_slice() else {
            panic!("expected exactly one paired peer");
        };
        assert_eq!(listed["peerId"], receipt.peer_id);
        assert_eq!(listed["label"], "Laptop");

        let revoked = access("revoke")
            .args(["--peer-id", &receipt.peer_id])
            .output()
            .await
            .unwrap();
        assert_eq!(json_output(revoked), json!({"revoked": true}));
        assert_eq!(
            json_output(access("peers").output().await.unwrap()),
            json!([])
        );

        let expired = command()
            .args(["host", "access", "peers", "--timeout-ms", "1", "--root"])
            .arg(&backup)
            .output()
            .await
            .unwrap();
        let diagnostic = String::from_utf8_lossy(&expired.stderr);
        assert!(
            expired.status.code() == Some(70) || diagnostic.contains("observation timed out"),
            "{diagnostic}"
        );

        drop(accepted);
        peer.close().await;
        endpoint.close().await;
        relay.shutdown().await.unwrap();
        stop.cancel();
        server.await.unwrap().unwrap();
        registration.remove().unwrap();
    })
    .await
    .expect("CLI invite and relay redemption did not finish");
}

#[tokio::test]
async fn host_access_keeps_bearer_prepare_and_revoke_and_requires_one_revoke_target() {
    let sandbox = fixture::Sandbox::new().await.unwrap();
    let host = open_host(&sandbox).await;
    let socket = sandbox
        .directory
        .path()
        .canonicalize()
        .unwrap()
        .join("host.sock");
    let listener = LocalListener::bind(&socket).unwrap();
    let registration = host.publish_registration(&socket, None).unwrap();
    let stop = CancellationToken::new();
    let server = tokio::spawn({
        let stop = stop.clone();
        async move { host.serve_local(listener, stop).await }
    });

    let executable = crate::maka_executable();
    let access = |subcommand| {
        let mut cmd = fixture::command_for(&executable, &sandbox.home, &sandbox.workspace);
        cmd.args([
            "host",
            "access",
            subcommand,
            "--timeout-ms",
            "15000",
            "--root",
        ])
        .arg(&sandbox.root);
        cmd
    };
    let prepared = access("prepare")
        .args(["--principal", "desktop"])
        .output()
        .await
        .unwrap();
    let pairing = json_output(prepared);
    assert!(
        pairing["credential"]
            .as_str()
            .unwrap()
            .starts_with("maka_rh_")
    );
    let id = pairing["credentialId"].as_str().unwrap();
    for (flags, expected) in [
        (&[][..], "required"),
        (
            &["--credential-id", id, "--peer-id", "peer"][..],
            "cannot be used with",
        ),
    ] {
        let rejected = access("revoke").args(flags).output().await.unwrap();
        assert_eq!(rejected.status.code(), Some(2));
        let diagnostic = String::from_utf8_lossy(&rejected.stderr);
        assert!(diagnostic.contains(expected), "{diagnostic}");
    }
    let revoked = access("revoke")
        .args(["--credential-id", id])
        .output()
        .await
        .unwrap();
    assert_eq!(json_output(revoked), json!({"revoked": true}));

    stop.cancel();
    server.await.unwrap().unwrap();
    registration.remove().unwrap();
}

#[tokio::test]
async fn host_relay_persists_offline_activates_on_start_and_clears_live() {
    timeout(Duration::from_secs(60), async {
        let sandbox = fixture::Sandbox::new().await.unwrap();
        let mut config = ServerConfig::default();
        config.relay = Some(RelayConfig::new(std::net::SocketAddr::from((
            [127, 0, 0, 1],
            0,
        ))));
        let relay = Server::spawn(config).await.unwrap();
        let relay_url = format!("http://{}", relay.http_addr().unwrap());
        let expected_url = format!("{relay_url}/");
        let executable = crate::maka_executable();
        let cli = |args: &[&str]| {
            let mut cmd = fixture::command_for(&executable, &sandbox.home, &sandbox.workspace);
            cmd.args(args)
                .args(["--timeout-ms", "15000", "--root"])
                .arg(&sandbox.root);
            cmd
        };

        // Configure persistent Public Relay while Host is stopped.
        let set_out = json_output(
            cli(&["host", "relay", "set", &relay_url, "--relay-only"])
                .output()
                .await
                .unwrap(),
        );
        assert_eq!(set_out["enabled"], true);
        assert_eq!(set_out["relayOnly"], true);
        assert_eq!(set_out["hostRunning"], false);
        assert_eq!(set_out["appliedLive"], false);
        assert_eq!(set_out["relays"][0]["endpoint"]["url"], expected_url);

        let show_offline = json_output(
            cli(&["host", "relay", "show", "--json"])
                .output()
                .await
                .unwrap(),
        );
        assert_eq!(show_offline["enabled"], true);
        assert_eq!(show_offline["hostRunning"], false);
        assert_eq!(show_offline["relays"][0]["endpoint"]["url"], expected_url);

        // Start Host without --relay CLI flags (matching supervised ServiceRun startup).
        let host_cmd = fixture::command_for(&executable, &sandbox.home, &sandbox.workspace);
        let mut host = crate::host_support::Host::spawn_command(host_cmd, &sandbox.root).unwrap();
        let (mut local, _socket) = host.ready().await.unwrap();

        // Persisted host_remote_transport must auto-connect on startup.
        let last_status = loop {
            let status = json_output(cli(&["host", "relay", "show"]).output().await.unwrap());
            if status["hostRunning"] == true
                && status["status"] == "connected"
                && status["connectedRelays"].as_array().is_some_and(|relays| {
                    relays
                        .iter()
                        .any(|r| r.as_str() == Some(expected_url.as_str()))
                })
            {
                break status;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        assert_eq!(last_status["enabled"], true);

        // Personal pairing invite succeeds through the auto-connected persisted relay.
        let invite = json_output(cli(&["host", "access", "invite"]).output().await.unwrap());
        assert!(
            invite["uri"]
                .as_str()
                .unwrap()
                .starts_with("maka://pair/v1?")
        );
        assert_eq!(invite["relays"][0]["url"], expected_url);

        // Clearing while running hot-disables Public Relay.
        let cleared = json_output(cli(&["host", "relay", "clear"]).output().await.unwrap());
        assert_eq!(cleared["enabled"], false);
        assert_eq!(cleared["hostRunning"], true);
        assert_eq!(cleared["appliedLive"], true);
        assert_eq!(cleared["relays"], json!([]));

        // Inviting without an active relay now fails with actionable CLI guidance.
        let rejected = cli(&["host", "access", "invite"]).output().await.unwrap();
        assert!(!rejected.status.success());
        let diagnostic = String::from_utf8_lossy(&rejected.stderr);
        assert!(
            diagnostic.contains("no active native relay routes"),
            "{diagnostic}"
        );
        assert!(diagnostic.contains("maka host relay set"), "{diagnostic}");
        assert!(
            diagnostic.contains("maka host join --invite-link"),
            "{diagnostic}"
        );

        host.quit(&mut local).await.unwrap();
        relay.shutdown().await.unwrap();
    })
    .await
    .expect("host relay persistence and live clear test timed out");
}

#[tokio::test]
async fn host_leave_without_membership_keeps_public_relay_rejects_bad_ca_and_cleans_corrupt_file() {
    timeout(Duration::from_secs(60), async {
        let sandbox = fixture::Sandbox::new().await.unwrap();
        let mut config = ServerConfig::default();
        config.relay = Some(RelayConfig::new(std::net::SocketAddr::from((
            [127, 0, 0, 1],
            0,
        ))));
        let relay = Server::spawn(config).await.unwrap();
        let relay_url = format!("http://{}", relay.http_addr().unwrap());
        let expected_url = format!("{relay_url}/");
        let executable = crate::maka_executable();
        let cli = |args: &[&str]| {
            let mut cmd = fixture::command_for(&executable, &sandbox.home, &sandbox.workspace);
            cmd.args(args)
                .args(["--timeout-ms", "15000", "--root"])
                .arg(&sandbox.root);
            cmd
        };

        let _ = json_output(
            cli(&["host", "relay", "set", &relay_url, "--relay-only"])
                .output()
                .await
                .unwrap(),
        );

        // Invalid --ca-der must be rejected before overwriting the saved valid relay config.
        let bad_ca = sandbox.directory.path().join("bad-ca.der");
        std::fs::write(&bad_ca, b"not-a-valid-der-certificate").unwrap();
        let mut bad_set = cli(&["host", "relay", "set", "https://relay.example.com"]);
        bad_set.arg("--ca-der").arg(&bad_ca);
        let bad_out = bad_set.output().await.unwrap();
        assert!(!bad_out.status.success());
        let bad_err = String::from_utf8_lossy(&bad_out.stderr);
        assert!(
            bad_err.contains("invalid relay CA certificate"),
            "{bad_err}"
        );
        let still_saved = json_output(cli(&["host", "relay", "show"]).output().await.unwrap());
        assert_eq!(still_saved["relays"][0]["endpoint"]["url"], expected_url);

        // Place a marker at shared-config.json to verify no-membership leave never deletes it.
        let shared_cfg = sandbox.root.join(maka_skills::SHARED_CONFIG_STATE);
        std::fs::write(&shared_cfg, br#"{"marker":true}"#).unwrap();

        let host_cmd = fixture::command_for(&executable, &sandbox.home, &sandbox.workspace);
        let mut host = crate::host_support::Host::spawn_command(host_cmd, &sandbox.root).unwrap();
        let (mut local, _socket) = host.ready().await.unwrap();

        loop {
            let status = json_output(cli(&["host", "relay", "show"]).output().await.unwrap());
            if status["hostRunning"] == true && status["status"] == "connected" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        // Running host leave with only Public Relay (no server membership) must be a no-op.
        let left = json_output(cli(&["host", "leave"]).output().await.unwrap());
        assert_eq!(left["left"], false);
        assert_eq!(left["live"], true);
        assert!(left.get("serverUrl").is_none());
        assert!(
            shared_cfg.exists(),
            "shared-config.json must not be deleted when not joined"
        );

        // Public Relay must remain connected and ready to issue invites immediately.
        let status_after = json_output(cli(&["host", "relay", "show"]).output().await.unwrap());
        assert_eq!(status_after["status"], "connected");
        let invite = json_output(cli(&["host", "access", "invite"]).output().await.unwrap());
        assert!(
            invite["uri"]
                .as_str()
                .unwrap()
                .starts_with("maka://pair/v1?")
        );

        host.quit(&mut local).await.unwrap();

        // Offline leave must clean up a corrupted maka-server.json cleanly.
        let membership_file = sandbox.root.join("maka-server.json");
        std::fs::write(&membership_file, b"{corrupt json").unwrap();
        let cleaned = json_output(cli(&["host", "leave"]).output().await.unwrap());
        assert_eq!(cleaned["left"], true);
        assert_eq!(cleaned["live"], false);
        assert!(cleaned.get("serverUrl").is_none());
        assert!(!membership_file.exists());
        assert!(!shared_cfg.exists());

        relay.shutdown().await.unwrap();
    })
    .await
    .expect("host leave no-op and corrupt membership cleanup test timed out");
}
