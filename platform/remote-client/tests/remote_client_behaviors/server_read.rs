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

use maka_remote_client::{
    DeviceIdentity, MakaServerReadClient, MirrorReadFilter, RegisteredRootId, RootId,
    ServerDeviceRole, ServerReadError,
};
use maka_remote_transport::TlsTrust;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::Arc};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};
use tokio_rustls::TlsAcceptor;

const TOKEN: &str = "fixture_member_token";

#[tokio::test]
async fn reads_the_directory_and_mirror_over_authenticated_https() {
    let peer = DeviceIdentity::generate().unwrap().public_key().to_string();
    let root: RegisteredRootId = "ab".repeat(32).parse().unwrap();
    let revoked_root = "cd".repeat(32);
    let directory = json!({
        "directoryRevision": 7,
        "hosts": [{
            "rootId": root, "peerId": peer, "displayName": "Fleet Host",
            "relayUrls": [{"url": "https://relay.example/", "quicPort": 8443, "certSha256": null}],
            "capabilities": ["agent"], "lastHeartbeatAtMs": null, "joinedAtMs": 123,
            "revokedAtMs": null, "revision": 2, "online": false,
        }],
        "devices": [{
            "peerId": peer, "displayName": "Operator", "role": "control", "joinedAtMs": 456,
            "revokedAtMs": null, "revision": 5,
        }],
        "revokedPeers": [peer],
        "revokedHosts": [{"rootId": revoked_root, "peerId": peer, "revokedAtMs": 789, "revision": 7}],
        "relayAuthToken": "fixture-relay-token",
    });
    let mut invalid_directory = directory.clone();
    invalid_directory["hosts"][0]["rootId"] = json!("A".repeat(64));
    let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    let pin = Sha256::digest(cert.cert.der()).into();
    let config = rustls::ServerConfig::builder_with_provider(
        rustls::crypto::aws_lc_rs::default_provider().into(),
    )
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![cert.cert.der().clone()],
        rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()).into(),
    )
    .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("https://{}", listener.local_addr().unwrap());
    let client = MakaServerReadClient::new(&origin, TlsTrust::LeafSha256(pin)).unwrap();
    let cursor = json!({"revision": "a+b", "sessionId": "session/42"});
    let transcript_cursor = json!({"revision": "a+b", "sequence": 42});
    let requests = [
        (
            "/api/v1/directory".into(),
            vec![],
            "200 OK",
            directory.clone(),
        ),
        (
            "/api/v1/directory".into(),
            vec![],
            "200 OK",
            invalid_directory,
        ),
        (
            "/api/v1/mirror/sessions".into(),
            vec![
                ("repo_identity", "org/repo + staging".to_owned()),
                ("root_id", root.to_string()),
                ("cursor", cursor.to_string()),
                ("limit", "10".to_owned()),
            ],
            "200 OK",
            json!({"sessions": [], "nextCursor": null, "coverage": []}),
        ),
        (
            format!("/api/v1/mirror/sessions/{root}/session%2F42%3F"),
            vec![
                ("cursor", transcript_cursor.to_string()),
                ("limit", "2".into()),
            ],
            "200 OK",
            json!({"readOnlyMirror": true, "nextCursor": null}),
        ),
        (
            "/api/v1/mirror/search".into(),
            vec![("q", "one & two".to_owned())],
            "401 Unauthorized",
            Value::Null,
        ),
        (
            "/api/v1/mirror/projects".into(),
            vec![],
            "302 Found",
            Value::Null,
        ),
    ];
    let server = tokio::spawn(async move {
        for (path, query, status, response) in requests {
            let (stream, _) = listener.accept().await.unwrap();
            let mut io = BufReader::new(acceptor.accept(stream).await.unwrap());
            let mut line = String::new();
            io.read_line(&mut line).await.unwrap();
            let target = line
                .strip_prefix("GET ")
                .and_then(|line| line.strip_suffix(" HTTP/1.1\r\n"))
                .expect("authenticated GET");
            let url = reqwest::Url::parse(&format!("{origin}{target}")).unwrap();
            assert_eq!(url.path(), path);
            assert_eq!(
                url.query_pairs().into_owned().collect::<BTreeMap<_, _>>(),
                query
                    .into_iter()
                    .map(|(key, value)| (key.to_owned(), value))
                    .collect()
            );
            let mut authorization = None;
            loop {
                line.clear();
                assert_ne!(io.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some((key, value)) = line.split_once(':')
                    && key.eq_ignore_ascii_case("authorization")
                {
                    authorization = Some(value.trim().to_owned());
                }
            }
            assert_eq!(authorization.unwrap(), format!("Bearer {TOKEN}"));
            let body = response.to_string();
            let response = format!(
                "HTTP/1.1 {status}\r\nConnection: close\r\nLocation: /api/v1/directory\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            io.write_all(response.as_bytes()).await.unwrap();
        }
    });

    let snapshot = client.directory(TOKEN).await.unwrap();
    assert_eq!(snapshot.hosts[0].root_id, root);
    assert_eq!(snapshot.devices[0].role, ServerDeviceRole::Control);
    assert_eq!(snapshot.revoked_hosts[0].root_id.as_str(), revoked_root);
    assert_eq!(serde_json::to_value(snapshot).unwrap(), directory);
    assert!(matches!(
        client.directory(TOKEN).await,
        Err(ServerReadError::Json(_))
    ));

    let sessions = client
        .mirror_sessions(
            TOKEN,
            MirrorReadFilter {
                repo_identity: Some("org/repo + staging"),
                root_id: Some(&root),
                cursor: Some(&cursor),
                limit: Some(10),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        sessions,
        json!({"sessions": [], "nextCursor": null, "coverage": []})
    );
    assert_eq!(
        client
            .mirror_transcript(
                TOKEN,
                &root,
                "session/42?",
                Some(&transcript_cursor),
                Some(2)
            )
            .await
            .unwrap(),
        json!({"readOnlyMirror": true, "nextCursor": null})
    );
    assert!(matches!(
        client.mirror_search(TOKEN, "one & two", None).await,
        Err(ServerReadError::Status(reqwest::StatusCode::UNAUTHORIZED))
    ));
    assert!(matches!(
        client.mirror_projects(TOKEN).await,
        Err(ServerReadError::Status(reqwest::StatusCode::FOUND))
    ));
    server.await.unwrap();
}

#[test]
fn registered_root_ids_convert_to_uri_root_ids_with_explicit_validation() {
    let canonical = "0123456789abcdef".repeat(4);
    let registered: RegisteredRootId = canonical.parse().unwrap();
    let address = RootId::from(registered.clone());
    assert_eq!(address.as_str(), canonical);
    assert_eq!(RegisteredRootId::try_from(address).unwrap(), registered);

    for value in ["dev_Root-1".to_owned(), "a".repeat(63), "A".repeat(64)] {
        let address: RootId = value.parse().unwrap();
        assert!(RegisteredRootId::try_from(address).is_err());
    }
}
