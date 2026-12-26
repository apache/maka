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
  assert.equal(restoreConversation(saved, [{ ...host, ephemeral: true }]), undefined);
  assert.equal(restoreConversation(saved, []), undefined);
  assert.equal(conversationBookmark({ ...host, ephemeral: true }, 'ma_chat'), null);
});
