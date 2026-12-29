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
import { conversationBookmark, restoreConversation } from '../app/state/lastConversation.ts';

const host = {
  rootId: 'computer',
  hostName: 'Mac',
  peerId: 'peer',
  paired: true,
  pairingId: 'first',
  endpoints: [],
};
test('restore the selected Baka computer without pinning a superseded bot session', () => {
  assert.deepEqual(restoreConversation(conversationBookmark(host), [host]), {
    rootId: host.rootId,
    binding: 'first',
    sessionId: '',
  });
});
test('never restore a conversation into a replacement pairing or a temporary host', () => {
  const saved = conversationBookmark(host, 'ma_chat');
  assert.equal(restoreConversation(saved, [host])?.sessionId, 'ma_chat');
  assert.equal(restoreConversation(saved, [{ ...host, pairingId: 'second' }]), undefined);
  assert.equal(
    restoreConversation(saved, [{ ...host, paired: false, ephemeral: true }]),
    undefined,
  );
  assert.equal(restoreConversation(saved, []), undefined);
  assert.equal(conversationBookmark({ ...host, paired: false, ephemeral: true }, 'ma_chat'), null);
});

test('only a mirrored bookmark waits for its directory and still requires its original binding', () => {
  const loading = { generation: 7, origin: 'https://example.test', sync: 'loading' } as const;
  const ready = { ...loading, sync: 'ready' } as const;
  const mirror = { ...host, mirrored: true, serverBinding: 'server-' + 'a'.repeat(64) };
  const direct = conversationBookmark(host, 'ma_direct');
  assert.equal(restoreConversation(direct, [host], loading)?.sessionId, 'ma_direct');
  for (const sessionId of ['', 'ma_chat']) {
    const saved = conversationBookmark(mirror, sessionId);
    const pending = restoreConversation(saved, [host], loading);
    assert.ok(pending?.target === 'restoreMirror');
    assert.equal(pending.generation, loading.generation);
    assert.equal(restoreConversation(pending.saved, [mirror], ready)?.sessionId, sessionId);
    const replaced = { ...mirror, serverBinding: 'server-' + 'b'.repeat(64) };
    assert.equal(restoreConversation(pending.saved, [replaced], ready), undefined);
  }
});
