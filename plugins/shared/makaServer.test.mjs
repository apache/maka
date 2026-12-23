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

import assert from 'node:assert/strict';
import test from 'node:test';

import { buildServerInviteLink } from '../../products/maka/web-nsh/src/lib/crypto.ts';
import { parseServerInviteLink } from './makaServer.ts';

test('buildServerInviteLink and parseServerInviteLink roundtrip private relay profile and grants', () => {
  // Matches Rust Invite (#[serde(flatten)] pub profile: Option<ServerProfile>) top-level JSON.
  const issuedInviteFromServer = {
    controlPeerId: '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef',
    controlRelays: [
      {
        url: 'https://relay.example.com/',
        quicPort: 7842,
        certSha256: 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
      },
    ],
    relayGrants: {
      'https://relay.example.com/': 'mrg1.eyJ2IjoxfQ.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA',
    },
    serverUrl: 'https://lan.maka.test:3341/',
    serverUrls: ['https://lan.maka.test:3341/', 'https://192.168.1.10:3341/'],
    token: 'join_test_token',
    certSha256: 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
    role: 'device',
  };

  const uri = buildServerInviteLink(issuedInviteFromServer);

  const parsed = parseServerInviteLink(uri);
  assert.equal(parsed.inviteToken, 'join_test_token');
  assert.equal(parsed.role, 'device');
  assert.equal(parsed.displayUrl, 'https://lan.maka.test:3341/');
  assert.deepEqual(parsed.serverUrls, [
    'https://lan.maka.test:3341/',
    'https://192.168.1.10:3341/',
  ]);
  assert.ok(parsed.serverUrl.startsWith('maka://server/v1?'));

  const inner = new URLSearchParams(parsed.serverUrl.slice('maka://server/v1?'.length));
  assert.equal(inner.get('controlPeerId'), issuedInviteFromServer.controlPeerId);
  assert.deepEqual(
    JSON.parse(inner.get('controlRelays') ?? '[]'),
    issuedInviteFromServer.controlRelays,
  );
  assert.deepEqual(
    JSON.parse(inner.get('relayGrants') ?? '{}'),
    issuedInviteFromServer.relayGrants,
  );
  assert.equal(inner.get('invite'), null);
});

test('parseServerInviteLink supports relay-only invites without HTTP url and rejects incomplete profile', () => {
  const relayOnly =
    'maka://server/v1?controlPeerId=peer1&controlRelays=' +
    encodeURIComponent(JSON.stringify([{ url: 'https://relay.example.com/' }])) +
    '&relayGrants=' +
    encodeURIComponent(JSON.stringify({ 'https://relay.example.com/': 'mrg1.abc.def' })) +
    '&invite=tok1';
  const parsed = parseServerInviteLink(relayOnly);
  assert.equal(parsed.displayUrl, 'maka://peer1/');
  assert.equal(parsed.serverUrls, undefined);
  assert.ok(parsed.serverUrl.includes('relayGrants'));

  assert.throws(() => parseServerInviteLink('maka://server/v1?controlPeerId=peer1&invite=tok1'));
  assert.throws(() =>
    parseServerInviteLink(
      'maka://server/v1?controlPeerId=peer1&controlRelays=not-json&invite=tok1',
    ),
  );
  assert.throws(() =>
    parseServerInviteLink(
      'maka://server/v1?controlPeerId=peer1&controlRelays=%5B%7B%22url%22%3A%22https%3A%2F%2Fr%2F%22%7D%5D&relayGrants=bad&invite=tok1',
    ),
  );
});
