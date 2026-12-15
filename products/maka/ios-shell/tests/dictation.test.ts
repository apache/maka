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
import { setImmediate } from 'node:timers/promises';
import {
  createDictationPreferences,
  dictationStorageKey,
} from '../app/state/dictationPreferences.ts';

const computer = { rootId: 'root', peerId: 'peer' };
const key = dictationStorageKey(computer.rootId, computer.peerId);
const cloud = '["connection",1]';
const empty = { hosts: [], server: null };
const paired = { hosts: [computer], server: null };

function fixture() {
  const data = new Map([[key, cloud]]);
  const storage = {
    getItem: async (key: string) => data.get(key) ?? null,
    async setItem(key: string, choice: string) {
      data.set(key, choice);
    },
    async removeItem(key: string) {
      data.delete(key);
    },
  };
  const preferences = createDictationPreferences(storage);
  return { data, storage, preferences };
}

test('unpairing revokes only the saved root and peer, without a live connection', async () => {
  const { data, preferences } = fixture();
  data.set('maka.ios.dictation.root.other', cloud);
  data.set('maka.ios.dictation.other.peer', cloud);
  await preferences.clearDictationPreference(computer.rootId, computer.peerId);
  assert.equal(data.has('maka.ios.dictation.root.peer'), false);
  assert.equal(await preferences.read(key), null);
  assert.equal(data.size, 2);
});

test('cold start and reconnect keep consent, pairing again clears even an unflushed grant', async () => {
  const { preferences, data } = fixture();
  const offline = { ...paired, connections: {} };
  const online = { ...paired, connections: { root: { status: 'connected' } } };
  preferences.applySnapshot(null, offline);
  preferences.applySnapshot(offline, online);
  preferences.applySnapshot(online, offline);
  preferences.applySnapshot(offline, online);
  assert.equal(await preferences.read(key), cloud);
  preferences.applySnapshot(online, empty);
  preferences.applySnapshot(empty, online);
  assert.equal(await preferences.read(key), null);
  assert.equal(data.has(key), false);
});

test('a failed removal cannot restore consent and a new pairing removes it again', async () => {
  const { storage, preferences, data } = fixture();
  const remove = storage.removeItem;
  storage.removeItem = async () => {
    throw new Error('storage unavailable');
  };
  await preferences.clearDictationPreference(computer.rootId, computer.peerId);
  assert.equal(data.get(key), cloud);
  assert.equal(await preferences.read(key), null);
  storage.removeItem = remove;
  preferences.applySnapshot(empty, paired);
  assert.equal(await preferences.read(key), null);
  assert.equal(data.has(key), false);
  await preferences.save(key, cloud);
  assert.equal(await preferences.read(key), cloud);
});

test('unpairing online waits out an earlier Enable write before removing its grant', async () => {
  const { preferences, storage, data } = fixture();
  data.clear();
  const gate = Promise.withResolvers<void>();
  const save = storage.setItem;
  storage.setItem = async (key, value) => {
    await gate.promise;
    await save(key, value);
  };
  const saving = preferences.save(key, cloud);
  const clearing = preferences.clearDictationPreference(computer.rootId, computer.peerId);
  await setImmediate();
  gate.resolve();
  await Promise.all([saving, clearing]);
  assert.equal(data.has(key), false);
});

test('both readers wait for revocation without blocking another computer', async () => {
  const { storage, preferences, data } = fixture();
  const other = dictationStorageKey('other', computer.peerId);
  data.set(other, cloud);
  const gate = Promise.withResolvers<void>();
  const remove = storage.removeItem;
  storage.removeItem = async (key) => {
    await gate.promise;
    await remove(key);
  };
  const clearing = preferences.clearDictationPreference(computer.rootId, computer.peerId);
  const reads = Promise.all([preferences.read(key), preferences.read(key)]);
  assert.equal(await preferences.read(other), cloud);
  assert.equal(await Promise.race([reads, setImmediate('pending')]), 'pending');
  assert.equal(data.get(key), cloud);
  gate.resolve();
  await clearing;
  assert.deepEqual(await reads, [null, null]);
});

test('directory discovery and WebSocket sessions are not new pairings; replacing the server retires mirrors', async () => {
  const { preferences } = fixture();
  const mirror = { hosts: [{ ...computer, mirrored: true }], server: { generation: 1 } };
  const socket = { hosts: [{ ...computer, ephemeral: true }], server: null };
  preferences.applySnapshot(empty, socket);
  preferences.applySnapshot(socket, mirror);
  preferences.applySnapshot(mirror, mirror);
  assert.equal(await preferences.read(key), cloud);
  preferences.applySnapshot(mirror, { ...empty, server: { generation: 2 } });
  assert.equal(await preferences.read(key), null);
});
