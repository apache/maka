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
import { classifyConnectLink } from '../app/state/connectLink.ts';

test('classifyConnectLink routes pair URIs, server invite URIs, and rejects invalid input', () => {
  assert.deepEqual(classifyConnectLink('   '), { kind: 'empty' });

  const pair = classifyConnectLink('  maka://pair/v1?payload=abc123  ');
  assert.deepEqual(pair, { kind: 'pair', uri: 'maka://pair/v1?payload=abc123' });

  const server = classifyConnectLink(
    'maka://server/v1?url=https%3A%2F%2Fmaka.example.com%3A3341&invite=tok123',
  );
  assert.equal(server.kind, 'server');
  if (server.kind === 'server') {
    assert.equal(server.invitation.serverUrl, 'https://maka.example.com:3341');
    assert.equal(server.invitation.inviteToken, 'tok123');
  }

  assert.deepEqual(classifyConnectLink('maka://server/join?broken=1'), {
    kind: 'invalid_server',
  });
  assert.deepEqual(classifyConnectLink('maka://pair/'), { kind: 'invalid' });
  assert.deepEqual(classifyConnectLink('https://example.com/not-maka'), { kind: 'invalid' });
});
