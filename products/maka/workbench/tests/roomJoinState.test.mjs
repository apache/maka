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
  defaultJoinRootId,
  isJoinHostAvailable,
  joinHostStatusKey,
  reconcileJoinRootId,
  shouldShowJoinHostPicker,
} from '../app/roomJoinState.ts';

test('single host hides the join host picker and defaults to local root', () => {
  const roots = [
    { rootId: 'r_local', name: 'Mac', kind: 'local', connected: true, state: 'local' },
  ];
  assert.equal(shouldShowJoinHostPicker(roots), false);
  assert.equal(defaultJoinRootId(roots, 'r_local', 'r_local'), 'r_local');
});

test('multi-host prefers active online remote root and falls back to local when active is offline', () => {
  const roots = [
    { rootId: 'r_local', name: 'Mac', kind: 'local', connected: true, state: 'local' },
    { rootId: 'r_win', name: 'Windows', kind: 'remote', connected: true, state: 'direct' },
    { rootId: 'r_linux', name: 'Linux', kind: 'remote', connected: false, state: 'offline' },
    { rootId: 'r_wsl', name: 'Ubuntu', kind: 'wsl', connected: false, state: 'connecting' },
  ];
  assert.equal(shouldShowJoinHostPicker(roots), true);
  assert.equal(defaultJoinRootId(roots, 'r_win', 'r_local'), 'r_win');
  assert.equal(defaultJoinRootId(roots, 'r_linux', 'r_local'), 'r_local');
  assert.equal(defaultJoinRootId(roots, 'r_missing', 'r_local'), 'r_local');
  assert.equal(isJoinHostAvailable(roots[0]), true);
  assert.equal(isJoinHostAvailable(roots[1]), true);
  assert.equal(isJoinHostAvailable(roots[2]), false);
  assert.equal(joinHostStatusKey(roots[1]), null);
  assert.equal(joinHostStatusKey(roots[2]), 'Offline');
  assert.equal(joinHostStatusKey(roots[3]), 'Connecting…');
  assert.equal(
    joinHostStatusKey({
      rootId: 'r_reconn',
      name: 'Workstation',
      kind: 'remote',
      connected: false,
      state: 'reconnecting',
    }),
    'Reconnecting…',
  );
});

test('handles empty roots, web sessions without localRootId, all-offline, and dynamic convergence', () => {
  assert.equal(shouldShowJoinHostPicker([]), false);
  assert.equal(defaultJoinRootId([], '', ''), '');
  assert.equal(reconcileJoinRootId([], 'r_win', ''), '');

  // Web startup: localRootId is absent from roots; once roots arrive, converge to first online host.
  const webRoots = [
    { rootId: 'r_off', name: 'Office', kind: 'remote', connected: false, state: 'offline' },
    { rootId: 'r_win', name: 'Windows', kind: 'remote', connected: true, state: 'direct' },
  ];
  assert.equal(defaultJoinRootId(webRoots, '', ''), 'r_win');
  assert.equal(reconcileJoinRootId(webRoots, '', ''), 'r_win');

  // All hosts offline without localRootId in list: converge to active or first known root so reconnect unlocks it.
  const allOffline = [
    { rootId: 'r_a', name: 'Alpha', kind: 'remote', connected: false, state: 'offline' },
    { rootId: 'r_b', name: 'Beta', kind: 'remote', connected: false, state: 'reconnecting' },
  ];
  assert.equal(defaultJoinRootId(allOffline, 'r_b', ''), 'r_b');
  assert.equal(defaultJoinRootId(allOffline, '', ''), 'r_a');
  assert.equal(reconcileJoinRootId(allOffline, 'r_b', ''), 'r_b');
  assert.equal(reconcileJoinRootId(allOffline, 'r_removed', ''), 'r_a');

  // Selected remote host removed from list (shrinking to single local host): converge back to local.
  const singleLocal = [
    { rootId: 'r_local', name: 'Mac', kind: 'local', connected: true, state: 'local' },
  ];
  assert.equal(reconcileJoinRootId(singleLocal, 'r_win', 'r_local'), 'r_local');
  assert.equal(shouldShowJoinHostPicker(singleLocal), false);
});
