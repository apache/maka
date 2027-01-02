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
import { createRequire } from 'node:module';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { runInNewContext } from 'node:vm';
import { build } from 'esbuild';

async function loadStage() {
  const { outputFiles } = await build({
    entryPoints: [fileURLToPath(new URL('./ui/index.tsx', import.meta.url))],
    bundle: true,
    platform: 'node',
    format: 'cjs',
    tsconfigRaw: {},
    external: ['nsh', 'maka/host', './Notes*'],
    write: false,
  });
  const module = {};
  const require = createRequire(import.meta.url);
  const signal = (value) =>
    Object.assign(() => value, {
      set: (next) => {
        value = next;
      },
    });
  runInNewContext(outputFiles[0].text, {
    module,
    setTimeout,
    clearTimeout,
    TextEncoder,
    TextDecoder,
    require(id) {
      if (id === 'nsh') return { signal, context: signal };
      if (id === 'maka/host') return { host: { systemLocale: 'en' } };
      if (id.startsWith('./Notes')) return {};
      return require(id);
    },
  });
  return module.exports.activate;
}

test('Notes stage shares a personal listing retry and reuses the recovered results', async () => {
  const activate = await loadStage();
  let lists = 0;
  const host = {
    async query() {
      if (++lists === 1) throw new Error('notes unavailable');
      return { notes: [{ id: 'plan', title: 'Plan', tags: [], links: [] }] };
    },
    subscribe: async () => ({ next: async () => null }),
  };
  const { search } = activate({ host, instance: ['notes'] }).exports.notes;
  const ctx = { sessionId: 's', workspaceAvailable: false };
  const results = await Promise.all([search('pl', ctx), search('plan', ctx)]);
  for (const hits of results) assert.equal(hits[0]?.id, 'note:plan');
  assert.equal((await search('plan', ctx))[0]?.id, 'note:plan');
  assert.equal(lists, 2);
});

test('Notes stage keeps personal routes through a failed workspace scan and retries', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const activate = await loadStage();
  const unavailable = new Error('workspace unavailable');
  let offline = true;
  const host = {
    query: async () => ({
      notes: [{ id: 'plan', title: 'Plan', tags: [], links: [] }],
    }),
    async subscribe(endpoint) {
      if (endpoint === 'notes') return { next: async () => null };
      if (offline) throw unavailable;
      const rows = [{ entries: [{ path: 'Plan.md', kind: 'file' }] }];
      return { next: async () => rows.shift(), close: async () => {} };
    },
    pathLabel: (path) => path,
    readFile: async () => {
      throw new Error('filename only');
    },
  };
  const { search } = activate({ host, instance: ['notes'] }).exports.notes;
  const ctx = { sessionId: 's', workspaceAvailable: true };
  const personal = await search('plan', { ...ctx, workspaceAvailable: false });
  assert.equal(personal[0].route.params.uri, 'note://plan');
  await assert.rejects(search('unmatched', ctx), (error) => error === unavailable);
  assert.deepEqual(await search('plan', ctx).catch(() => []), personal);
  offline = false;
  const both = await search('plan', ctx);
  assert.equal(both.length, 2);
  assert.deepEqual(both[0], personal[0]);
  assert.equal(both[1].id, 'ws-md:Plan.md');
  assert.equal(both[1].route.params.fileTarget.sessionId, 's');
  assert.equal((await search('unmatched', ctx)).length, 0);
});
