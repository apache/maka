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
import { setImmediate as drain } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { runInNewContext } from 'node:vm';
import { build } from 'esbuild';

const bundle = await build({
  entryPoints: [fileURLToPath(new URL('../app/RoomReactions.tsx', import.meta.url))],
  format: 'cjs',
  tsconfigRaw: {},
  write: false,
});

function openRoom(storage) {
  const module = { exports: {} };
  const signal = (value) =>
    Object.assign(() => value, {
      set(next) {
        value = next;
      },
    });
  runInNewContext(bundle.outputFiles[0].text, {
    module,
    require: () => ({ Storage: storage, signal }),
  });
  return module.exports;
}

const key = 'maka.room.reactions.recent';

test('reaction history merges early edits before saving and keeps the newest edit first', async () => {
  const read = Promise.withResolvers();
  const write = Promise.withResolvers();
  const saved = [];
  let first = true;
  const room = openRoom({
    async getItem(k) {
      return k === key ? read.promise : null;
    },
    async setItem(k, value) {
      if (k !== key) return;
      if (first) {
        first = false;
        await write.promise;
      }
      saved.push(JSON.parse(value));
    },
  });
  room.defaultDoubleClickReaction();
  room.recordRecentReaction('👍');
  read.resolve(JSON.stringify(['🚀', '👍', '🔥']));
  await drain();
  room.recordRecentReaction('🎉');
  await drain();
  write.resolve();
  await drain();
  assert.deepEqual(saved.at(-1), ['🎉', '👍', '🚀', '🔥']);
  assert.ok(room.quickReactionChoices().includes('🎉'));
});

test('unread reaction history survives until a later edit can recover it', async () => {
  let saved = JSON.stringify(['🚀']);
  let readable = false;
  const room = openRoom({
    async getItem(k) {
      if (k !== key) return null;
      if (!readable) throw new Error('storage unavailable');
      return saved;
    },
    async setItem(k, value) {
      if (k === key) saved = value;
    },
  });
  room.recordRecentReaction('🎉');
  await drain();
  assert.deepEqual(JSON.parse(saved), ['🚀']);
  readable = true;
  room.recordRecentReaction('👍');
  await drain();
  assert.deepEqual(JSON.parse(saved), ['👍', '🎉', '🚀']);
});

test('recent reactions replace invalid values only on a new edit', async () => {
  for (const raw of ['', '{', '{}', 'null']) {
    const writes = [];
    const room = openRoom({
      async getItem(k) {
        return k === key ? raw : null;
      },
      async setItem(k, value) {
        writes.push([k, JSON.parse(value)]);
      },
    });
    room.quickReactionChoices();
    await drain();
    assert.deepEqual(writes, []);
    room.recordRecentReaction('🎉');
    await drain();
    assert.deepEqual(writes, [[key, ['🎉']]]);
  }
});

test('multiple edits waiting for the first read submit one merged history', async () => {
  const read = Promise.withResolvers();
  const writes = [];
  const room = openRoom({
    getItem: () => read.promise,
    async setItem(k, value) {
      writes.push(JSON.parse(value));
    },
  });
  room.recordRecentReaction('👍');
  room.recordRecentReaction('🎉');
  room.recordRecentReaction('🔥');
  read.resolve(JSON.stringify(['🚀', null, '👍']));
  await drain();
  assert.deepEqual(writes, [['🔥', '🎉', '👍', '🚀']]);
});
