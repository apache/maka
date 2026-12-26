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
import { allowsSessionHost, sessionLink } from '../app/state/pendingDeepLink.ts';

test('in-chat links can open the current computer without granting external or cross-host access', () => {
  const source = 'a'.repeat(64);
  const other = 'b'.repeat(64);
  const local = sessionLink('maka://session/ma_worker', source)!;
  assert.equal(local.rootId, source);
  assert.equal(local.sessionId, 'ma_worker');
  const url = 'maka://root/' + other + '/session/ma_worker';
  const remote = sessionLink(url, source)!;
  assert.equal(remote.rootId, other);
  for (const flags of [{ mirrored: true }, { ephemeral: true }]) {
    const host = { rootId: other, ...flags };
    assert.equal(allowsSessionHost(local, { rootId: source, ...flags }), true);
    assert.equal(allowsSessionHost(sessionLink(url, other)!, host), true);
    assert.equal(allowsSessionHost(sessionLink(url)!, host), false);
    assert.equal(allowsSessionHost(remote, host), false);
  }
  assert.equal(allowsSessionHost(remote, { rootId: other }), true);
});
