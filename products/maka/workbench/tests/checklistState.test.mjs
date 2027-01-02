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
  entryPoints: [fileURLToPath(new URL('../app/checklistState.ts', import.meta.url))],
  format: 'cjs',
  tsconfigRaw: {},
  write: false,
});

function openTab(Storage) {
  const module = { exports: {} };
  const signal = (value) =>
    Object.assign(() => value, {
      set(next) {
        value = next;
      },
    });
  runInNewContext(bundle.outputFiles[0].text, {
    module,
    require: () => ({
      Storage,
      signal,
      batch: (fn) => fn(),
      cleanup() {},
      createText: () => signal(''),
    }),
  });
  return async (id, digest) => {
    let first = true;
    const state = module.exports.createChecklistState(
      {
        async watch() {
          return {
            async next() {
              if (!first) return new Promise(() => {});
              first = false;
              return { enabled: true, digest, total: 1, offset: 0, items: [{ text: 'task' }] };
            },
          };
        },
      },
      id,
    );
    await drain();
    return state;
  };
}

test('checklist dismissals in separate tabs preserve other sessions without reviving cleared entries', async () => {
  const data = new Map();
  const storage = {
    async getItem(key) {
      return data.get(key) ?? null;
    },
    async setItem(key, value) {
      data.set(key, value);
    },
  };
  const first = openTab(storage);
  const second = openTab(storage);
  const a = await first('a', 'a1');
  const b = await second('b', 'b1');
  a.hide();
  await drain();
  b.hide();
  await drain();
  const reopened = openTab(storage);
  assert.equal((await reopened('a', 'a1')).shown(), false);
  assert.equal((await reopened('b', 'b1')).shown(), false);

  assert.equal((await reopened('a', 'a2')).shown(), true);
  await drain();
  (await first('c', 'c1')).hide();
  await drain();
  const latest = openTab(storage);
  assert.equal((await latest('a', 'a1')).shown(), true);
  assert.equal((await latest('b', 'b1')).shown(), false);
  assert.equal((await latest('c', 'c1')).shown(), false);
});

test('only an explicit dismissal repairs a malformed checklist record', async () => {
  for (const raw of ['', '{', '[]', 'null']) {
    const writes = [];
    const tab = openTab({
      async getItem() {
        return raw;
      },
      async setItem(key, value) {
        writes.push([key, JSON.parse(value)]);
      },
    });
    const state = await tab('a', 'a1');
    assert.deepEqual(writes, []);
    state.hide();
    await drain();
    assert.deepEqual(writes, [['maka.checklist.dismissed', { a: 'a1' }]]);
  }
});

test('after a read failure the next hide retries the first dismissal against fresh storage', async () => {
  let readable = true;
  let saved = null;
  const tab = openTab({
    async getItem() {
      if (!readable) throw new Error('unavailable');
      return saved;
    },
    async setItem(key, value) {
      saved = value;
    },
  });
  const a = await tab('a', 'a1');
  readable = false;
  a.hide();
  await drain();
  assert.equal(saved, null);
  saved = JSON.stringify({ other: 'new', invalid: null });
  readable = true;
  (await tab('b', 'b1')).hide();
  await drain();
  assert.deepEqual(JSON.parse(saved), { other: 'new', a: 'a1', b: 'b1' });
});
