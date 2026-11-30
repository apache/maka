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
import { registerHooks } from 'node:module';
import test from 'node:test';

const appRoot = new URL('../app/', import.meta.url);
const native = {
  nsh: `export const signal = v => { const r = () => v; r.set = n => { v = n; }; return r; };
    export const cleanup = () => {}; export const host = { call: async () => null };
    export const platform = { os: 'macos', idiom: 'desktop' };`,
  locale: `export const tr = (k, v) => v ? k.replace(/\\{(\\w+)\\}/g, (_, n) => String(v[n] ?? '')) : k;`,
};
const hooks = registerHooks({
  resolve(spec, ctx, next) {
    const inApp = ctx.parentURL?.startsWith(appRoot.href);
    const key = inApp && spec === './locale' ? 'locale' : spec;
    if (key in native)
      return { url: `data:text/javascript,${encodeURIComponent(native[key])}`, shortCircuit: true };
    return next(inApp && spec.startsWith('.') && !/\.\w+$/.test(spec) ? `${spec}.ts` : spec, ctx);
  },
});
const {
  admitWorkspaceLocation,
  locateWorkspaceDirectory,
  registerProjectDirectory,
  restoreArchivedProject,
} = await import(new URL('projectRegistration.ts', appRoot));
hooks.deregister();

const outcomeReply = (outcome) => ({
  operationId: 'op-1',
  reply: { receipt: { kind: 'recorded', outcome } },
});
const reply = (value) => outcomeReply({ kind: 'returned', result: { kind: 'success', value } });
const opts = { pause: async () => {} };
const admit = (host, path) => admitWorkspaceLocation(host, path, opts);
const register = (host, path) => registerProjectDirectory(host, path, opts);
const project = (id, name, path, extra, rev = 'a') => ({
  reference: { id, revision: rev.repeat(64) },
  name,
  archived: false,
  available: true,
  path,
  ...extra,
});
const locs = (roots, revision = 1) => ({ source: { kind: 'managed', revision }, roots });
const unavail = () => {
  throw new Error('agent_directory_unavailable');
};

function makeHost(cfg = {}) {
  const {
    roots = [{ name: 'work', path: '/work' }],
    locations = locs([]),
    projectFor = () => null,
    probeDir = unavail,
    ...overrides
  } = cfg;
  return {
    refresh: async () => {},
    pendingSettings: async () => [],
    pendingControls: async () => [],
    dismissControl: async () => {},
    query: async (_ep, m, input) => {
      if (m === 'directories')
        return input.kind === 'roots'
          ? { kind: 'roots', roots: typeof roots === 'function' ? roots() : roots }
          : {
              kind: 'children',
              directory: { name: 'dir', path: probeDir(input.path) },
              children: [],
              after: null,
            };
      if (m === 'workspaceLocations') return locations;
      const existing = projectFor(input);
      const name = existing?.name ?? input.path.split('/').filter(Boolean).at(-1) ?? input.path;
      return { kind: 'directory', location: { path: input.path, name, project: existing } };
    },
    ...overrides,
  };
}

test('admitWorkspaceLocation handles existing roots, symlinks, Windows casing, and pending settings', async () => {
  let calls = 0;
  const mut = async () => (calls++, reply({ status: 'committed' }));
  const inside = makeHost({
    roots: [{ name: 'Code', path: '/Users/dev/code' }],
    settingsMutation: mut,
  });
  assert.equal(await admit(inside, '/Users/dev/code/maka'), '/Users/dev/code/maka');
  const symlink = makeHost({
    roots: [{ name: 'tmp', path: '/private/tmp' }],
    probeDir: (p) => (p === '/tmp/repo' ? '/private/tmp/repo' : unavail()),
    settingsMutation: mut,
  });
  assert.equal(await admit(symlink, '/tmp/repo'), '/private/tmp/repo');
  assert.equal(calls, 0);
  const blocked = makeHost({ roots: [], pendingSettings: async () => [{ id: 'pending-1' }] });
  await assert.rejects(admit(blocked, '/outside/repo'), /Manage locations/);
  const win = locateWorkspaceDirectory(
    [
      { name: 'Root', path: 'C:\\Users\\dev' },
      { name: 'Code', path: 'C:\\Users\\dev\\code' },
    ],
    'c:\\users\\DEV\\Code\\maka',
    'windows',
  );
  assert.deepEqual([win?.root.name, win?.names], ['Code', ['maka']]);
});

test('admitWorkspaceLocation appends deduplicated root, respects ancestor roots, and resolves symlinks on poll', async () => {
  const base = [{ name: 'maka', path: '/work/existing/maka' }];
  let [polls, saved] = [0, null];
  const host = makeHost({
    roots: () =>
      saved && ++polls >= 2 ? [...base, { name: 'maka (2)', path: '/private/other/maka' }] : base,
    probeDir: (p) =>
      saved && polls >= 2 && p === '/other/maka' ? '/private/other/maka' : unavail(),
    locations: locs([{ label: 'maka', path: '/work/existing/maka' }]),
    settingsMutation: async (ep, m, input) => (
      assert.deepEqual([ep, m], ['settings', 'updateWorkspaceLocations']),
      (saved = input.roots),
      reply({ status: 'committed' })
    ),
  });
  assert.equal(await admit(host, '/other/maka'), '/private/other/maka');
  assert.deepEqual(saved, [
    { label: 'maka', path: '/work/existing/maka' },
    { label: 'maka (2)', path: '/other/maka' },
  ]);
  assert.equal(polls, 2);

  let [dupPolls, mutations] = [0, 0];
  const anc = makeHost({
    roots: () => (++dupPolls >= 2 ? [{ name: 'other', path: '/other' }] : []),
    locations: locs([{ label: 'other', path: '/other' }], 2),
    settingsMutation: async () => (mutations++, reply({ status: 'committed' })),
  });
  assert.equal(await admit(anc, '/other/maka'), '/other/maka');
  assert.deepEqual([mutations, dupPolls], [0, 2]);
});

test('registerProjectDirectory auto-admits, retries changed conflicts, and dismisses unknown outcomes', async () => {
  let admitted = false;
  let calls = 0;
  const controls = [];
  const created = project('p-new', 'repo', '/extra/repo');
  const host = makeHost({
    roots: () => (admitted ? [{ name: 'repo', path: '/extra/repo' }] : []),
    projectFor: (input) => (
      assert.deepEqual(input, { kind: 'directory', path: '/extra/repo' }), null
    ),
    settingsMutation: async () => ((admitted = true), reply({ status: 'committed' })),
    control: async (method, input) => (
      controls.push([method, input]),
      reply(++calls === 1 ? { kind: 'changed' } : { kind: 'committed', project: created })
    ),
  });
  assert.deepEqual(await register(host, '/extra/repo'), { kind: 'registered', project: created });
  assert.equal(calls, 2);
  assert.deepEqual(controls[0], [
    'project',
    { kind: 'register', path: '/extra/repo', expected: null },
  ]);

  const dismissed = [];
  for (const [outcome, pattern] of [
    [{ kind: 'not_executed' }, /did not run\. Try again\./],
    [{ kind: 'unknown' }, /The original result is unconfirmed\. Check its receipt\./],
  ]) {
    const errHost = makeHost({
      control: async () => outcomeReply(outcome),
      dismissControl: async (id) => dismissed.push(id),
    });
    await assert.rejects(register(errHost, '/work/repo'), pattern);
  }
  assert.deepEqual(dismissed, ['op-1']);
});

test('registerProjectDirectory reconciles pending controls via recoverControl and rejects non-recorded receipts', async () => {
  const [recovered, dismissed] = [[], []];
  let pending = [
    { id: 'op-unprepared', method: 'project', reference: null },
    { id: 'op-unknown', method: 'project', reference: { id: 'ref-1' } },
  ];
  const created = project('p-reconciled', 'repo', '/work/repo');
  const replies = {
    'op-unavailable': { receipt: { kind: 'unavailable', diagnostic: 'receipt store offline' } },
    'op-not-recorded': { receipt: { kind: 'not_recorded' } },
    'op-unresolved': outcomeReply({ kind: 'unresolved' }).reply,
    'op-unknown': outcomeReply({ kind: 'unknown' }).reply,
  };
  let dispatched = 0;
  const host = makeHost({
    pendingControls: async () => pending,
    recoverControl: async (id) => {
      recovered.push(id);
      if (id === 'op-unprepared') {
        pending = pending.filter((op) => op.id !== id);
        throw new Error('client operation ended before dispatch');
      }
      return replies[id];
    },
    dismissControl: async (id) => (
      dismissed.push(id), (pending = pending.filter((op) => op.id !== id))
    ),
    control: async () => (dispatched++, reply({ kind: 'committed', project: created })),
  });
  assert.deepEqual(await register(host, '/work/repo'), { kind: 'registered', project: created });
  assert.deepEqual(
    [recovered, dismissed, dispatched],
    [['op-unprepared', 'op-unknown'], ['op-unknown'], 1],
  );
  for (const [id, pattern] of [
    ['op-unresolved', /The original result is unconfirmed\. Check its receipt\./],
    ['op-unavailable', /receipt store offline/],
    ['op-not-recorded', /The original result is unconfirmed\. Check its receipt\./],
  ]) {
    pending = [{ id, method: 'project', reference: { id: 'ref-2' } }];
    await assert.rejects(register(host, '/work/repo'), pattern);
  }
  assert.equal(dispatched, 1);
});

test('registerProjectDirectory returns archived without mutating and handles active/worktree paths', async () => {
  const archived = project('p-old', 'Legacy', '/work/legacy', { archived: true });
  let mutated = false;
  const archHost = makeHost({
    projectFor: () => archived,
    control: async () => ((mutated = true), reply({ kind: 'committed', project: archived })),
  });
  const archOutcome = await register(archHost, '/work/legacy');
  assert.deepEqual([mutated, archOutcome.kind, archOutcome.project], [false, 'archived', archived]);

  const active = project('p-active', 'App', '/work/app');
  const controls = [];
  const activeHost = makeHost({
    projectFor: () => active,
    control: async (method, input) => (
      controls.push([method, input]),
      reply({ kind: 'committed', project: project('p-active', 'App', input.path, undefined, 'b') })
    ),
  });
  assert.equal((await register(activeHost, '/work/app')).kind, 'already_active');
  assert.equal(controls.length, 0);

  const wt = await register(activeHost, '/work/app-wt');
  assert.deepEqual([wt.kind, wt.project.path], ['already_active', '/work/app-wt']);
  assert.deepEqual(controls, [
    ['project', { kind: 'register', path: '/work/app-wt', expected: active.reference }],
  ]);
});

test('restoreArchivedProject restores, binds new worktrees, and rejects changed project identity', async () => {
  const archived = project('p-arch', 'Legacy', '/work/legacy-old', { archived: true });
  const restored = project('p-arch', 'Legacy', '/work/legacy-old', undefined, 'b');
  const bound = project('p-arch', 'Legacy', '/work/legacy-wt', undefined, 'c');
  const controls = [];
  const host = makeHost({
    query: undefined,
    control: async (method, input) => (
      controls.push([method, input]),
      reply({ kind: 'committed', project: input.kind === 'restore' ? restored : bound })
    ),
  });
  assert.deepEqual(await restoreArchivedProject(host, archived, '/work/legacy-wt'), bound);
  assert.deepEqual(controls, [
    ['project', { kind: 'restore', project: archived.reference }],
    ['project', { kind: 'register', path: '/work/legacy-wt', expected: restored.reference }],
  ]);

  let swapCalls = 0;
  const swapped = makeHost({
    projectFor: () => project('p-other', 'Other', '/work/legacy-wt', { archived: true }),
    control: async () => (swapCalls++, reply({ kind: 'changed' })),
  });
  await assert.rejects(
    restoreArchivedProject(swapped, archived, '/work/legacy-wt'),
    /Projects changed/,
  );
  assert.equal(swapCalls, 1);
});
