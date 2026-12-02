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
import { createPublicKey, verify } from 'node:crypto';
import test from 'node:test';
import { parseServerInviteLink } from '../../../../plugins/shared/makaServer.ts';
import {
  buildHostJoinCommand,
  buildServerInviteLink,
  createDeviceEnrollmentProof,
  createDeviceEnrollmentProofPureJs,
  enrollmentSigningPayload,
} from '../src/lib/crypto.ts';

// Raw 32-byte Ed25519 public key wrapped in RFC 8410 SubjectPublicKeyInfo DER prefix.
const ED25519_SPKI_PREFIX = Buffer.from('302a300506032b6570032100', 'hex');

test('createDeviceEnrollmentProof produces a verifiable Ed25519 proof for maka.server.enrollment.v1', async () => {
  const token = 'inv_test_token_12345';
  const { peerId, proof } = await createDeviceEnrollmentProof(token);

  assert.match(peerId, /^[0-9a-f]{64}$/);
  assert.match(proof, /^[0-9a-f]{128}$/);

  const rawPub = Buffer.from(peerId, 'hex');
  const spki = Buffer.concat([ED25519_SPKI_PREFIX, rawPub]);
  const publicKey = createPublicKey({ key: spki, format: 'der', type: 'spki' });
  const payload = Buffer.from(enrollmentSigningPayload(token));
  assert.equal(payload.toString('utf8'), 'maka.server.enrollment.v1\0device\ninv_test_token_12345');

  const ok = verify(null, payload, publicKey, Buffer.from(proof, 'hex'));
  assert.equal(ok, true);

  const wrong = verify(
    null,
    Buffer.from(enrollmentSigningPayload('inv_wrong')),
    publicKey,
    Buffer.from(proof, 'hex'),
  );
  assert.equal(wrong, false);
});

test('buildServerInviteLink round-trips through shared parseServerInviteLink', () => {
  const withoutPin = buildServerInviteLink({
    serverUrl: 'https://maka.example.com:8444',
    token: 'tok-abc',
  });
  assert.deepEqual(parseServerInviteLink(withoutPin), {
    serverUrl: 'https://maka.example.com:8444',
    inviteToken: 'tok-abc',
  });

  const pin = 'a'.repeat(64);
  const withPin = buildServerInviteLink({
    serverUrl: 'https://192.168.1.5:8444',
    token: 'tok-xyz',
    certSha256: pin,
  });
  assert.deepEqual(parseServerInviteLink(withPin), {
    serverUrl: 'https://192.168.1.5:8444',
    inviteToken: 'tok-xyz',
    certSha256: pin,
  });
});

test('buildHostJoinCommand includes required --root and quotes labels safely', () => {
  const simple = buildHostJoinCommand({
    serverUrl: 'https://maka.example.com',
    token: 'tok_123',
  });
  assert.equal(
    simple,
    'maka host join https://maka.example.com --token tok_123 --root ~/.maka/root',
  );

  const complex = buildHostJoinCommand({
    serverUrl: 'https://10.0.0.5:8444',
    token: 'tok_456',
    rootPath: '/srv/maka root',
    label: "M4n5ter's Linux Box",
    certSha256: 'b'.repeat(64),
  });
  assert.equal(
    complex,
    `maka host join https://10.0.0.5:8444 --token tok_456 --root '/srv/maka root' --name 'M4n5ter'\\''s Linux Box' --cert-sha256 ${'b'.repeat(64)}`,
  );

  const tailscaleHttp = buildHostJoinCommand({
    serverUrl: 'http://100.64.0.10:8444',
    token: 'tok_ts',
  });
  assert.equal(
    tailscaleHttp,
    'maka host join http://100.64.0.10:8444 --token tok_ts --root ~/.maka/root --allow-insecure-http',
  );

  const localHttp = buildHostJoinCommand({
    serverUrl: 'http://127.0.0.1:8444',
    token: 'tok_local',
  });
  assert.equal(
    localHttp,
    'maka host join http://127.0.0.1:8444 --token tok_local --root ~/.maka/root',
  );
});

test('createDeviceEnrollmentProofPureJs produces valid Ed25519 proofs without WebCrypto subtle', () => {
  const token = 'inv_tailscale_http';
  const { peerId, proof } = createDeviceEnrollmentProofPureJs(token);
  assert.match(peerId, /^[0-9a-f]{64}$/);
  assert.match(proof, /^[0-9a-f]{128}$/);

  const spki = Buffer.concat([ED25519_SPKI_PREFIX, Buffer.from(peerId, 'hex')]);
  const publicKey = createPublicKey({ key: spki, format: 'der', type: 'spki' });
  assert.equal(
    verify(
      null,
      Buffer.from(enrollmentSigningPayload(token)),
      publicKey,
      Buffer.from(proof, 'hex'),
    ),
    true,
  );
});
