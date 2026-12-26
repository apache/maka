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
import {
  directoryAfterDisconnect,
  HostOfflineError,
  MakaWebRpcClient,
  requireUpdateHost,
} from '../../web-nsh/src/lib/webRpc.ts';

test('a waiting Host can reconnect after going offline but not after revocation between status polls', () => {
  const host = { rootId: 'a', peerId: 'one', joinedAtMs: 1, revokedAtMs: null };
  const other = { ...host, rootId: 'b', peerId: 'two' };
  const directory = { hosts: [host, other] };
  requireUpdateHost(directory, host);
  const offline = directoryAfterDisconnect(
    directory,
    host,
    new HostOfflineError('host_offline', 'offline'),
  );
  requireUpdateHost(offline, host);
  const revoked = new HostOfflineError('host_revoked', 'revoked');
  const next = directoryAfterDisconnect(offline, host, revoked);
  assert.throws(() => requireUpdateHost(next, host), { code: 'host_revoked' });
  requireUpdateHost(next, other);
  const replacement = { ...host, joinedAtMs: 2 };
  requireUpdateHost(directoryAfterDisconnect({ hosts: [replacement] }, host, revoked), replacement);
});

test('a network failure requesting a Web ticket becomes an offline disconnect', async () => {
  const tickets = {
    requestWebTicket: async () => {
      throw new TypeError('Load failed');
    },
  };
  await assert.rejects(
    MakaWebRpcClient.connect(tickets, 'root-a', { origin: 'http://127.0.0.1:3341' }),
    (error) =>
      error instanceof HostOfflineError &&
      error.code === 'disconnected' &&
      error.message === 'Load failed',
  );
});

test('a temporary HTTP ticket failure keeps its status for the reconnect policy', async () => {
  const unavailable = Object.assign(new Error('503 Service Unavailable'), { status: 503 });
  const tickets = {
    requestWebTicket: async () => {
      throw unavailable;
    },
  };
  await assert.rejects(
    MakaWebRpcClient.connect(tickets, 'root-a', { origin: 'http://127.0.0.1:3341' }),
    (error) => error === unavailable,
  );
});
