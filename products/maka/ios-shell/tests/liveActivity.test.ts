/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements. See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership. The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License. You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied. See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

import assert from 'node:assert/strict';
import test from 'node:test';
import type { AgentSession, AgentSessionPage, HostStateSnapshot } from '../app/bridge';
import { liveActivityModel } from '../app/state/liveActivityModel.ts';
import {
  catalogHead,
  catalogInput,
  catalogPages,
  catalogRetry,
} from '../app/state/sessionCatalogCore.ts';

const page = (revision: string, sessions: AgentSession[], after: string | null = null) =>
  ({ revision, sessions, after }) as AgentSessionPage;
const row = (id: string, activity: string, extra = {}) =>
  ({ id, activity, ...extra }) as AgentSession;
const host = (rootId: string, generation = 1) => ({ rootId, generation });
const environment = (
  saved: { rootId: string; mirrored?: boolean }[],
  connected: ReturnType<typeof host>[],
  directory?: NonNullable<HostStateSnapshot['server']>['sync'],
  revoked = false,
) => ({ saved, connected, directory, revoked });
const a = host('a');
const b = host('b');

test('without the extension or bootstrap no subscriptions or native updates are planned', () => {
  const model = liveActivityModel();
  assert.equal(model.reconcile(undefined), undefined);
  assert.equal(model.publish([], undefined, 100), undefined);
  const plan = model.reconcile(environment([{ rootId: 'a' }, { rootId: 'b' }], [a, b]))!;
  assert.equal(plan.clear, false);
  const unchanged = model.reconcile(environment([a, b], [a, b]))!;
  assert.deepEqual(unchanged.start, []);
  assert.deepEqual(unchanged.stop, []);
  assert.deepEqual(
    plan.start.map(({ host, input }) => [host.rootId, input.filter, input.rootsOnly]),
    [
      ['a', 'active', false],
      ['b', 'active', false],
    ],
  );
});

test('complete multi-page snapshots count distinct hosts and exclude private or archived sessions', () => {
  const model = liveActivityModel();
  const plan = model.reconcile(environment([{ rootId: 'a' }, { rootId: 'b' }], [a, b]))!;
  const ah = plan.start[0].host;
  const bh = plan.start[1].host;
  const ar = model.receive(ah, '1')!;
  const br = model.receive(bh, '1')!;
  const pages = catalogPages(page('1', [row('same', 'working')], 'next'), 'head');
  assert.equal(pages.cursor, 'next');
  assert.equal(model.complete(ar, pages.result(), 100), false);
  assert.equal(model.complete(br, catalogHead(page('1', [row('same', 'waiting')])), 101), true);
  assert.equal(model.publish([a, b], undefined, 101), undefined);
  pages.next(
    page('1', [
      row('child', 'waiting'),
      row('secret', 'working', { incognito: true }),
      row('archived', 'waiting', { archived: true }),
    ]),
  );
  assert.equal(pages.cursor, null);
  assert.equal(model.complete(ar, pages.result(), 100), true);
  assert.deepEqual(model.publish([a, b], undefined, 102), {
    kind: 'update',
    running: 1,
    waiting: 2,
    observedAt: 100,
    partial: false,
  });
  assert.equal(model.publish([a, b], undefined, 103), undefined);

  const disconnected = model.reconcile(environment([{ rootId: 'a' }, { rootId: 'b' }], [a]))!;
  assert.equal(disconnected.clear, false);
  assert.deepEqual(disconnected.stop, [bh]);
  assert.deepEqual(model.publish([a], undefined, 103), {
    kind: 'update',
    running: 1,
    waiting: 1,
    observedAt: 100,
    partial: true,
  });
  const empty = model.receive(ah, '2')!;
  assert.equal(model.complete(empty, catalogHead(page('2', [])), 104), true);
  assert.equal(model.publish([a], undefined, 104), undefined);
  const unpaired = model.reconcile(environment([{ rootId: 'a' }], [a]))!;
  assert.equal(unpaired.clear, true);
  assert.deepEqual(unpaired.stop, [ah]);
  assert.equal(model.current(empty), false);
});

test('late pages and old generations cannot overwrite a newer complete revision; revocation clears', () => {
  const model = liveActivityModel();
  const plan = model.reconcile(environment([{ rootId: 'a' }, { rootId: 'b' }], [a, b]))!;
  const ah = plan.start[0].host;
  const bh = plan.start[1].host;
  const old = model.receive(ah, '1')!;
  const oldPages = catalogPages(page('1', [row('old', 'waiting')], 'next'), 'head');
  const fresh = model.receive(ah, '2')!;
  assert.equal(model.complete(fresh, catalogHead(page('2', [row('new', 'working')])), 100), true);
  const br = model.receive(bh, '1')!;
  assert.equal(model.complete(br, catalogHead(page('1', [])), 101), true);
  assert.deepEqual(model.publish([a, b], undefined, 102), {
    kind: 'update',
    running: 1,
    waiting: 0,
    observedAt: 100,
    partial: false,
  });
  oldPages.next(page('1', [row('late', 'waiting')]));
  assert.equal(model.complete(old, oldPages.result(), 103), false);
  assert.equal(model.publish([a, b], undefined, 103), undefined);
  const newer = host('a', 2);
  const replaced = model.reconcile(environment([{ rootId: 'a' }, { rootId: 'b' }], [newer, b]))!;
  assert.deepEqual(replaced.stop, [ah]);
  assert.equal(model.current(fresh), false);
  assert.equal(model.publish([newer, b], undefined, 104), undefined);
  const denied = model.reconcile(
    environment([{ rootId: 'a' }, { rootId: 'b' }], [newer, b], undefined, true),
  )!;
  assert.equal(denied.clear, true);
  assert.equal(denied.start.length, 0);
  assert.equal(model.current(br), false);
  assert.equal(model.receive(bh, '2'), undefined);
});

test('partial directory preserves mirrored hosts, stale data expires, and watch errors fence pending pages', () => {
  const model = liveActivityModel();
  const plan = model.reconcile(environment([{ rootId: 'a', mirrored: true }], [a], 'ready'))!;
  const ah = plan.start[0].host;
  const pending = model.receive(ah, '1')!;
  assert.equal(model.fail(ah), true);
  assert.equal(model.complete(pending, catalogHead(page('1', [row('x', 'waiting')])), 100), false);
  assert.equal(
    model.complete(model.receive(ah, '2')!, catalogHead(page('2', [row('x', 'waiting')])), 100),
    true,
  );
  assert.equal(model.publish([a], 'loading', 400), undefined);
  const degraded = model.reconcile(environment([], [a], 'loading'))!;
  assert.equal(degraded.clear, false);
  assert.deepEqual(model.publish([a], 'loading', 101), {
    kind: 'update',
    running: 0,
    waiting: 1,
    observedAt: 100,
    partial: true,
  });
  const authoritative = model.reconcile(environment([], [], 'ready'))!;
  assert.equal(authoritative.clear, true);
  assert.deepEqual(authoritative.stop, [ah]);
});

test('paging uses active non-root scope, detects invalid cursors, and extend advances only once', () => {
  assert.equal(catalogInput('active').rootsOnly, false);
  assert.equal(catalogInput('all').rootsOnly, true);
  assert.equal(catalogInput('needs_you').rootsOnly, false);
  assert.throws(() => catalogHead(page('1', [], 'next')), /paging did not advance/);
  const pages = catalogPages(page('1', [row('one', 'working')], 'two'), 'head');
  pages.next(page('1', [row('two', 'waiting')], 'three'));
  assert.equal(pages.cursor, 'three');
  const window = pages.result();
  const extend = catalogPages(window, 'extend', window.seen);
  extend.next(page('1', [row('three', 'working')], 'four'));
  assert.equal(extend.cursor, null);
  assert.equal(extend.result().after, 'four');
  assert.deepEqual(
    extend.result().sessions.map(({ id }) => id),
    ['one', 'two', 'three'],
  );
  assert.throws(
    () =>
      catalogPages(page('1', [row('x', 'working')], 'x'), 'head').next(
        page('1', [row('y', 'working')], 'x'),
      ),
    /paging did not advance/,
  );
});

test('a changed revision retries only once and a window refresh never stitches revisions', () => {
  const first = catalogPages(page('old', [row('old', 'waiting')], 'next'), 'head');
  assert.throws(() => first.next(page('new', [row('new', 'working')])), /agent_catalog_changed/);
  assert.deepEqual(
    first.result().sessions.map(({ id }) => id),
    ['old'],
  );
  assert.equal(catalogRetry(new Error('agent_catalog_changed'), 0, 'head'), 'head');
  assert.equal(
    catalogRetry(
      new Error('Host rejected call or control request: agent_catalog_changed'),
      0,
      'extend',
    ),
    'refresh',
  );
  assert.equal(catalogRetry(new Error('agent_catalog_changed'), 1, 'head'), 'throw');
  assert.equal(catalogRetry(new Error('offline'), 0, 'head'), 'throw');
  const refreshed = catalogHead(page('new', [row('new', 'working')], 'later'));
  assert.deepEqual(
    refreshed.sessions.map(({ id }) => id),
    ['new'],
  );
  assert.equal(refreshed.after, 'later');
});

test('inbox needs-you pagination consumes the complete revision and keeps later duplicate rows', () => {
  const start = catalogInput('needs_you');
  assert.equal(start.filter, 'needs_you');
  assert.equal(start.rootsOnly, false);
  const inbox = catalogPages(page('7', [row('one', 'waiting')], 'cursor'), 'head');
  assert.deepEqual(
    catalogInput('needs_you', { kind: 'after', revision: '7', cursor: inbox.cursor! }).position,
    { kind: 'after', revision: '7', cursor: 'cursor' },
  );
  inbox.next(page('7', [row('one', 'working'), row('two', 'waiting')], 'last'));
  assert.equal(inbox.cursor, 'last');
  inbox.next(page('7', [row('three', 'waiting')]));
  assert.equal(inbox.cursor, null);
  assert.deepEqual(
    inbox.result().sessions.map(({ id, activity }) => [id, activity]),
    [
      ['one', 'working'],
      ['two', 'waiting'],
      ['three', 'waiting'],
    ],
  );
});
