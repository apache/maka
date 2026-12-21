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

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use maka_remote_pairing::{
    DeviceIdentity, PairingError, PairingTicketPayload, RelayEndpoint, SignedPairingTicket,
    derive_handshake_sas, parse_peer_id,
};
use serde_json::{Value, json};
use zeroize::Zeroizing;

const PREFIX: &str = "maka://pair/v1?payload=";
const SECRET: &str = "maka_pi_fixture_secret";

fn identity(seed: u8) -> DeviceIdentity {
    DeviceIdentity::from_secret(Zeroizing::new([seed; 32]))
}

fn payload(host: &DeviceIdentity) -> PairingTicketPayload {
    PairingTicketPayload {
        version: 1,
        root_id: "test-root".into(),
        host_name: "Host".into(),
        host_peer_id: host.public_key().to_string(),
        relays: vec![RelayEndpoint {
            url: "https://relay.example".into(),
            quic_port: Some(443),
            cert_sha256: Some("ab".repeat(32)),
        }],
        direct_endpoints: vec!["wss://host.example".into(), "ws://127.0.0.1:8787".into()],
        invite_id: "invite".into(),
        invite_secret: SECRET.into(),
        expires_at_ms: 100,
    }
}

#[test]
fn ticket_verifies_only_for_exact_signed_payload_and_before_expiry() {
    let host = identity(1);
    let ticket = SignedPairingTicket::sign(payload(&host), &host).unwrap();
    let uri = ticket.to_uri().unwrap();
    let decoded = SignedPairingTicket::parse_and_verify_uri(&uri, 99).unwrap();
    assert_eq!(
        serde_json::to_value(decoded.payload()).unwrap(),
        serde_json::to_value(payload(&host)).unwrap(),
    );
    assert!(!format!("{decoded:?} {:?}", decoded.payload()).contains(SECRET));
    assert!(matches!(
        SignedPairingTicket::parse_and_verify_uri(&uri, 100),
        Err(PairingError::Expired)
    ));
    assert!(SignedPairingTicket::parse_and_verify_uri(&format!("{uri}&extra=1"), 99).is_err());
    assert!(SignedPairingTicket::parse_and_verify_uri(&uri.replace("/v1?", "/v2?"), 99).is_err());

    let envelope: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD
            .decode(uri.strip_prefix(PREFIX).unwrap())
            .unwrap(),
    )
    .unwrap();
    let bytes = URL_SAFE_NO_PAD
        .decode(envelope["payload"].as_str().unwrap())
        .unwrap();
    let unsigned: Value = serde_json::from_slice(&bytes).unwrap();
    for (field, value) in [
        ("rootId", json!("other-root")),
        ("hostName", json!("Wrong host")),
        ("hostPeerId", json!(identity(2).public_key().to_string())),
        ("directEndpoints", json!(["wss://other.example"])),
        ("relays", json!([{"url":"https://other.example"}])),
        ("inviteId", json!("other-invite")),
        ("inviteSecret", json!("maka_pi_other_secret")),
        ("expiresAtMs", json!(101)),
    ] {
        let mut payload = unsigned.clone();
        payload[field] = value;
        let mut modified = envelope.clone();
        modified["payload"] = json!(URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload).unwrap()));
        let tampered = format!(
            "{PREFIX}{}",
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&modified).unwrap())
        );
        assert!(
            matches!(
                SignedPairingTicket::parse_and_verify_uri(&tampered, 99),
                Err(PairingError::Signature)
            ),
            "{field}"
        );
    }
}

#[test]
fn invalid_dial_targets_cannot_be_signed() {
    let host = identity(1);
    for direct in [
        "ws://lan.example",
        "ws://127.1",
        "ws://localhost.example",
        "ws://localhost@lan.example",
        "wss://user:pass@host.example/path?next=https://other.example",
        "wss:user@host.example/path?next=https://other.example",
        "wss:///host.example",
        "wss://host.example:0",
        "wss://",
        "host.example",
    ] {
        let mut ticket = payload(&host);
        ticket.direct_endpoints = vec![direct.into()];
        assert!(
            SignedPairingTicket::sign(ticket, &host).is_err(),
            "{direct}"
        );
    }
    let mut ticket = payload(&host);
    ticket.direct_endpoints = vec![
        "ws://localhost:8080".into(),
        "ws://[::1]:8080".into(),
        "ws://127.0.0.2:8989".into(),
    ];
    assert!(SignedPairingTicket::sign(ticket, &host).is_ok());
    for (url, port, cert) in [
        ("ftp://relay.example", None, None),
        ("https://", None, None),
        ("https://-invalid.example", None, None),
        ("https://[::1]:3340", None, None),
        ("http://relay.example", None, Some("ab".repeat(32))),
        (
            "https:user:pass@relay.example/?next=http://other.example",
            None,
            None,
        ),
        ("http://relay.example", Some(0), None),
        ("https://relay.example", None, Some("not-a-pin".into())),
    ] {
        let mut ticket = payload(&host);
        ticket.relays = vec![RelayEndpoint {
            url: url.into(),
            quic_port: port,
            cert_sha256: cert,
        }];
        assert!(SignedPairingTicket::sign(ticket, &host).is_err());
    }
    let mut ticket = payload(&host);
    ticket.relays.clear();
    assert!(matches!(
        SignedPairingTicket::sign(ticket, &host),
        Err(PairingError::NoNativeRelay)
    ));
}

#[test]
fn both_sides_confirm_the_same_exported_handshake() {
    let host = identity(1);
    let client = identity(2);
    let remote_host = parse_peer_id(&host.public_key().to_string()).unwrap();
    let remote_client = parse_peer_id(&client.public_key().to_string()).unwrap();
    let mut exporter = [7; 32];
    let host_code = derive_handshake_sas(&host.public_key(), &remote_client, &exporter);
    assert_eq!(
        host_code,
        derive_handshake_sas(&remote_host, &client.public_key(), &exporter)
    );
    assert_eq!(host_code.len(), 6);
    assert!(host_code.bytes().all(|b| b.is_ascii_digit()));
    exporter[0] ^= 1;
    assert_ne!(
        host_code,
        derive_handshake_sas(&remote_host, &remote_client, &exporter)
    );
}

#[test]
fn identity_survives_restart_with_a_canonical_id_and_private_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("keys/device.ed25519");
    let key = DeviceIdentity::load_or_create(&path).unwrap().public_key();
    assert_eq!(
        DeviceIdentity::load_or_create(&path).unwrap().public_key(),
        key
    );
    assert_eq!(parse_peer_id(&key.to_string()).unwrap(), key);
    assert!(parse_peer_id(&key.to_string().to_uppercase()).is_err());
    assert!(parse_peer_id(&"00".repeat(32)).is_err());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let permissions = std::fs::metadata(&path).unwrap().permissions();
        assert_eq!(permissions.mode() & 0o777, 0o600);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(matches!(
            DeviceIdentity::load_or_create(&path),
            Err(PairingError::IdentityFile)
        ));
    }
}

#[test]
fn room_invites_authenticate_routes_mode_and_expiry_separately_from_pairing() {
    use maka_remote_pairing::{
        RelayGrantScope, RelaySecret,
        room_invite::{RoomInvite, RoomMode, RoomRelayRoute, RoomRoutes},
    };
    use sha2::{Digest, Sha256};

    let host = identity(1);
    let issue = |routes| {
        RoomInvite::issue(
            &host,
            "room-1".into(),
            "讨论".into(),
            "Host".into(),
            "home_1".into(),
            RoomMode::ChatOnly,
            routes,
            100,
            99,
        )
    };
    let direct = RoomRoutes {
        relays: vec![],
        direct_addrs: vec!["127.0.0.1:1234".parse().unwrap()],
    };
    let relays: Vec<RoomRelayRoute> = payload(&host)
        .relays
        .into_iter()
        .map(RoomRelayRoute::from)
        .collect();
    let mixed = RoomRoutes {
        relays: relays.clone(),
        ..direct.clone()
    };
    let relay = RoomRoutes {
        relays,
        direct_addrs: vec![],
    };
    for routes in [direct, relay.clone(), mixed] {
        let (invite, uri) = issue(routes).unwrap();
        let parsed = RoomInvite::parse(&uri, 99).unwrap();
        assert_eq!(parsed, invite);
        assert_eq!(parsed.home_peer_id, host.public_key().to_string());
        assert_eq!(parsed.mode.as_str(), "chat_only");
        assert_eq!(
            parsed.secret_hash().as_slice(),
            Sha256::digest(parsed.redeem_secret.as_bytes()).as_slice()
        );
        assert!(!format!("{parsed:?}").contains(&parsed.redeem_secret));
        assert!(matches!(
            RoomInvite::parse(&uri, 100),
            Err(PairingError::Expired)
        ));
        assert!(RoomInvite::parse(&format!("{uri}&extra=1"), 99).is_err());
        assert!(SignedPairingTicket::parse_and_verify_uri(&uri, 99).is_err());
        let again = issue(parsed.routes).unwrap().0;
        assert_ne!(again.invite_id, invite.invite_id);
        assert_ne!(again.redeem_secret, invite.redeem_secret);

        let prefix = "maka://room-invite/v1?payload=";
        let bytes = URL_SAFE_NO_PAD
            .decode(uri.strip_prefix(prefix).unwrap())
            .unwrap();
        let (signature, payload) = bytes.split_at(64);
        let mut altered = invite;
        altered.mode = RoomMode::Collaborate;
        for forged in [
            [host.sign_enrollment(payload).as_slice(), payload].concat(),
            [signature, &serde_json::to_vec(&altered).unwrap()].concat(),
        ] {
            assert!(matches!(
                RoomInvite::parse(&format!("{prefix}{}", URL_SAFE_NO_PAD.encode(forged)), 99),
                Err(PairingError::Signature)
            ));
        }
    }

    assert!(
        issue(RoomRoutes {
            relays: vec![],
            direct_addrs: vec![]
        })
        .is_err()
    );
    for invalid in [
        "127.0.0.1:0",
        "0.0.0.0:1",
        "[::]:1",
        "[::ffff:0.0.0.0]:1",
        "224.0.0.1:1",
        "255.255.255.255:1",
    ] {
        let mut routes = relay.clone();
        routes.direct_addrs.push(invalid.parse().unwrap());
        assert!(issue(routes).is_err(), "{invalid}");
    }
    for invalid in [
        "https://host?token=secret",
        "https://user:password@host",
        "https://0.0.0.0",
        "ws://host",
    ] {
        let mut routes = relay.clone();
        routes.relays[0].endpoint.url = invalid.into();
        assert!(issue(routes).is_err(), "{invalid}");
    }

    // Scoped mrg1 grants roundtrip and redact in Debug; raw root secrets are rejected structurally.
    let secret = RelaySecret::new("room-invite-contract-root-secret").unwrap();
    let grant = secret
        .mint_grant(RelayGrantScope::RoomInvite, None, 200)
        .unwrap();
    let mut granted = relay.clone();
    granted.relays[0].relay_grant = Some(grant.clone());
    let (_signed, uri) = issue(granted.clone()).unwrap();
    let parsed = RoomInvite::parse(&uri, 99).unwrap();
    assert_eq!(parsed.routes, granted);
    assert!(!format!("{:?}", parsed.routes).contains(&grant));
    assert!(!uri.contains("room-invite-contract-root-secret"));

    let mut raw_secret_route = relay.clone();
    raw_secret_route.relays[0].relay_grant = Some("room-invite-contract-root-secret".into());
    assert!(
        issue(raw_secret_route).is_err(),
        "raw root secret must be rejected in RoomRelayRoute.relay_grant"
    );

    let guest_pub = DeviceIdentity::generate().unwrap().public_key();
    let other_pub = DeviceIdentity::generate().unwrap().public_key();
    let member_grant = secret
        .mint_grant(RelayGrantScope::RoomMember, Some(guest_pub), 200)
        .unwrap();
    let mut member_routes = relay;
    member_routes.relays[0].relay_grant = Some(member_grant);
    assert!(member_routes.validate_member(&guest_pub).is_ok());
    assert!(member_routes.validate_member(&other_pub).is_err());
    assert!(member_routes.validate_invite().is_err());
    assert!(issue(member_routes).is_err());
    assert!(granted.validate_invite().is_ok());
    assert!(granted.validate_member(&guest_pub).is_err());
}
