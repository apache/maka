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
const host = (rootId: string, generation = 1) => ({ rootId, generation, pendingReady: true });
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
  const ar = model.receive(ah)!;
  const br = model.receive(bh)!;
  const pages = catalogPages(page('1', [row('same', 'working')], 'next'), 'head');
  assert.equal(pages.cursor, 'next');
  assert.equal(model.complete(ar, pages.result(), 100), false);
  assert.equal(model.complete(br, catalogHead(page('1', [row('same', 'waiting')])), 101), true);
  assert.deepEqual(model.publish([a, b], undefined, 101), {
    kind: 'update',
    running: 0,
    waiting: 1,
    observedAt: 101,
    partial: true,
    offlineWaiting: false,
  });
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
    offlineWaiting: false,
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
    offlineWaiting: false,
  });
  const empty = model.receive(ah)!;
  assert.equal(model.complete(empty, catalogHead(page('2', [])), 104), true);
  assert.deepEqual(model.publish([a], undefined, 104), {
    kind: 'update',
    running: 0,
    waiting: 0,
    observedAt: 101,
    partial: true,
    offlineWaiting: true,
  });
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
  const old = model.receive(ah)!;
  const oldPages = catalogPages(page('1', [row('old', 'waiting')], 'next'), 'head');
  const fresh = model.receive(ah)!;
  assert.equal(model.complete(fresh, catalogHead(page('2', [row('new', 'working')])), 100), true);
  const br = model.receive(bh)!;
  assert.equal(model.complete(br, catalogHead(page('1', [])), 101), true);
  assert.deepEqual(model.publish([a, b], undefined, 102), {
    kind: 'update',
    running: 1,
    waiting: 0,
    observedAt: 100,
    partial: false,
    offlineWaiting: false,
  });
  oldPages.next(page('1', [row('late', 'waiting')]));
  assert.equal(model.complete(old, oldPages.result(), 103), false);
  assert.equal(model.publish([a, b], undefined, 103), undefined);
  const newer = host('a', 2);
  const replaced = model.reconcile(environment([{ rootId: 'a' }, { rootId: 'b' }], [newer, b]))!;
  assert.deepEqual(replaced.stop, [ah]);
  assert.equal(model.current(fresh), false);
  assert.equal(model.publish([newer, b], undefined, 104), undefined);
  model.fail(replaced.start[0].host, 'watch');
  assert.deepEqual(model.publish([newer, b], undefined, 105), {
    kind: 'update',
    running: 0,
    waiting: 0,
    observedAt: 101,
    partial: true,
    offlineWaiting: false,
  });
  const denied = model.reconcile(
    environment([{ rootId: 'a' }, { rootId: 'b' }], [newer, b], undefined, true),
  )!;
  assert.equal(denied.clear, true);
  assert.equal(denied.start.length, 0);
  assert.equal(model.current(br), false);
  assert.equal(model.receive(bh), undefined);
});

test('partial directory preserves mirrored hosts, stale data expires, and watch errors fence pending pages', () => {
  const model = liveActivityModel();
  const plan = model.reconcile(environment([{ rootId: 'a', mirrored: true }], [a], 'ready'))!;
  const ah = plan.start[0].host;
  const pending = model.receive(ah)!;
  assert.deepEqual(model.fail(ah, 'watch'), { action: 'retry', delay: 1000 });
  assert.equal(model.complete(pending, catalogHead(page('1', [row('x', 'waiting')])), 100), false);
  assert.equal(
    model.complete(model.receive(ah)!, catalogHead(page('2', [row('x', 'waiting')])), 100),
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
    offlineWaiting: false,
  });
  const authoritative = model.reconcile(environment([], [], 'ready'))!;
  assert.equal(authoritative.clear, true);
  assert.deepEqual(authoritative.stop, [ah]);
});

test('a quiet watch needs a real complete read to renew the same revision; idle peers age independently', () => {
  const model = liveActivityModel();
  const [{ host: active }, { host: idle }] = model.reconcile(environment([a, b], [a, b]))!.start;
  const working = catalogHead(page('1', [row('x', 'working')]));
  model.complete(model.receive(idle)!, catalogHead(page('1', [])), 10);
  for (const time of [100, 280, 460]) {
    const request = model.receive(active)!;
    if (time === 280) assert.equal(model.publish([a, b], undefined, time), undefined);
    model.complete(request, working, time);
    assert.deepEqual(model.publish([a, b], undefined, time), {
      kind: 'update',
      running: 1,
      waiting: 0,
      observedAt: time,
      partial: time >= 310,
      offlineWaiting: false,
    });
  }
  assert.deepEqual(model.publish([a, b], undefined, 760), { kind: 'clear' });
  assert.equal(model.publish([a, b], undefined, 761), undefined);
});

test('same-generation watch recovery isolates waiting ownership and fences failed reads', () => {
  const model = liveActivityModel();
  const [{ host: online }, { host: other }] = model.reconcile(environment([a, b], [a, b]))!.start;
  const waiting = catalogHead(page('w', [row('x', 'waiting')]));
  const empty = catalogHead(page('e', []));
  model.complete(model.receive(other)!, waiting, 90);
  const confirmed = model.publish([a, b], undefined, 90);
  assert.ok(confirmed?.kind === 'update' && confirmed.waiting === 1);
  const pending = model.receive(other)!;
  assert.deepEqual(model.fail(other, 'watch'), { action: 'retry', delay: 1000 });
  assert.deepEqual(model.fail(other, 'watch'), { action: 'retry', delay: 2000 });
  assert.equal(model.complete(pending, empty, 99), false);
  assert.deepEqual(model.fail(other, 'catalog'), { action: 'read', delay: 4000 });
  model.complete(model.receive(online)!, waiting, 100);
  assert.deepEqual(model.publish([a, b], undefined, 100), {
    kind: 'update',
    running: 0,
    waiting: 1,
    observedAt: 100,
    partial: true,
    offlineWaiting: false,
  });
  model.complete(model.receive(other)!, empty, 101);
  assert.deepEqual(model.publish([a, b], undefined, 101), {
    kind: 'update',
    running: 0,
    waiting: 1,
    observedAt: 100,
    partial: false,
    offlineWaiting: false,
  });
  assert.deepEqual(model.fail(other, 'watch'), { action: 'retry', delay: 1000 });
  model.reconcile(environment([a, { ...b, mirrored: true }], [a]));
  assert.equal(model.fail(other, 'watch'), undefined);
  model.complete(model.receive(online)!, empty, 102);
  assert.deepEqual(model.publish([a], undefined, 102), {
    kind: 'update',
    running: 0,
    waiting: 0,
    observedAt: 102,
    partial: true,
    offlineWaiting: false,
  });
});

test('a replacement watch preserves the activity until its first snapshot or failure', () => {
  for (const next of [host('a', 2), b]) {
    const model = liveActivityModel();
    const saved = [a, b];
    const [{ host: first }] = model.reconcile(environment(saved, [a]))!.start;
    const work = catalogHead(page('w', [row('task', 'working')]));
    model.complete(model.receive(first)!, work, 100);
    assert.equal(model.publish([a], 'ready', 100)?.kind, 'update');
    const plan = model.reconcile(environment(saved, [next]))!;
    assert.equal(plan.clear, false);
    const replacement = plan.start[0].host;
    assert.equal(model.publish([next], 'ready', 101), undefined);
    const request = model.receive(replacement)!;
    assert.equal(model.publish([next], 'ready', 102), undefined);
    model.complete(request, work, 103);
    const update = model.publish([next], 'ready', 103);
    assert.ok(update?.kind === 'update' && update.running === 1 && update.observedAt === 103);
    model.fail(replacement, 'catalog');
    assert.deepEqual(model.publish([next], 'ready', 104), { kind: 'clear' });
  }
});

test('historical attention cannot borrow time from another worker or a newer untrusted inbox', () => {
  for (const reconnect of [150, 500]) {
    const model = liveActivityModel();
    const saved = [a, b];
    const [{ host: first }] = model.reconcile(environment(saved, [a]))!.start;
    const waiting = catalogHead(page('q', [row('question', 'waiting')]));
    model.complete(model.receive(first)!, waiting, 100);
    assert.equal(model.publish([a], 'ready', 100)?.kind, 'update');
    model.complete(model.receive(first)!, waiting, 101);
    const untrusted = model.publish([{ ...a, pendingReady: false }], 'ready', 101);
    assert.ok(
      untrusted?.kind === 'update' && untrusted.waiting === 0 && untrusted.observedAt === 100,
    );
    assert.ok(model.reconcile(environment(saved, []))!.clear);
    const [{ host: second }] = model.reconcile(environment(saved, [b]))!.start;
    model.complete(
      model.receive(second)!,
      catalogHead(page('w', [row('job', 'working')])),
      reconnect,
    );
    const active = model.publish([b], 'ready', reconnect);
    assert.ok(active?.kind === 'update' && active.running === 1);
    assert.equal(active.observedAt, reconnect);
    assert.equal(active.offlineWaiting, false);
    model.complete(model.receive(second)!, catalogHead(page('e', [])), reconnect + 10);
    const idle = model.publish([b], 'ready', reconnect + 10);
    assert.ok(idle?.kind === 'update' && idle.running === 0 && idle.waiting === 0);
    assert.equal(idle.offlineWaiting, reconnect < 400);
    assert.equal(idle.observedAt, reconnect < 400 ? 100 : reconnect + 10);
    if (reconnect < 400) {
      const expired = model.publish([b], 'ready', 400);
      assert.ok(expired?.kind === 'update' && !expired.offlineWaiting);
    }
  }
});

test('a new worker keeps its full lifetime when offline attention expires ten seconds later', () => {
  const model = liveActivityModel();
  const saved = [a, b];
  const [{ host: first }] = model.reconcile(environment(saved, [a]))!.start;
  model.complete(model.receive(first)!, catalogHead(page('q', [row('question', 'waiting')])), 100);
  const initial = model.publish([a], 'ready', 100);
  assert.ok(initial?.kind === 'update' && initial.waiting === 1);
  assert.ok(model.reconcile(environment(saved, []))!.clear);
  const [{ host: second }] = model.reconcile(environment(saved, [b]))!.start;
  model.complete(model.receive(second)!, catalogHead(page('w', [row('job', 'working')])), 390);
  assert.deepEqual(model.publish([b], 'ready', 390), {
    kind: 'update',
    running: 1,
    waiting: 0,
    observedAt: 390,
    partial: true,
    offlineWaiting: false,
  });
  assert.equal(model.publish([b], 'ready', 400), undefined);
  assert.equal(model.publish([b], 'ready', 689), undefined);
  assert.deepEqual(model.publish([b], 'ready', 690), { kind: 'clear' });
});

test('an expired idle peer cannot keep a disconnected worker on screen', () => {
  const model = liveActivityModel();
  const [{ host: worker }, { host: idle }] = model.reconcile(environment([a, b], [a, b]))!.start;
  model.complete(model.receive(idle)!, catalogHead(page('e', [])), 100);
  model.complete(model.receive(worker)!, catalogHead(page('w', [row('job', 'working')])), 250);
  assert.equal(model.publish([a, b], 'ready', 250)?.kind, 'update');
  assert.equal(model.reconcile(environment([a, b], [b]))!.clear, false);
  assert.deepEqual(model.publish([b], 'ready', 410), { kind: 'clear' });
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

test('waiting sessions require a trustworthy inbox; a lost last host clears the activity', () => {
  const model = liveActivityModel();
  const [{ host: active }] = model.reconcile(environment([a], [a]))!.start;
  const work = catalogHead(page('1', [row('x', 'working'), row('y', 'waiting')]));
  model.complete(model.receive(active)!, work, 100);
  const ready = model.publish([a], undefined, 100);
  assert.ok(ready?.kind === 'update' && ready.waiting === 1);
  const partial = model.publish([{ ...a, pendingReady: false }], undefined, 101);
  assert.ok(partial?.kind === 'update' && partial.waiting === 0 && partial.running === 1);
  assert.equal(partial.partial, true);
  assert.deepEqual(model.publish([a], undefined, 102), ready);
  model.fail(active, 'watch');
  assert.deepEqual(model.publish([a], undefined, 103), { kind: 'clear' });
  assert.equal(model.reconcile(environment([a], []))!.clear, true);
});

test('device art follows live work across computers and resets to the safe automatic source', () => {
  const model = liveActivityModel();
  const both = [a, b];
  const [{ host: first }, { host: second }] = model.reconcile(environment(both, both))!.start;
  const working = catalogHead(page('w', [row('task', 'working')]));
  const idle = catalogHead(page('i', []));
  const waiting = catalogHead(page('q', [row('question', 'waiting')]));
  const workPng = [1],
    waitPng = [2],
    defaultPng = [3];
  const device = {
    kind: 'device' as const,
    thumbnail: (s: string) => (s === 'waiting' ? waitPng : workPng),
  };
  const personal = {
    ...b,
    kind: 'custom' as const,
    thumbnail: () => assert.fail('Host photo requested'),
  };
  model.complete(model.receive(first)!, working, 100);
  model.complete(model.receive(second)!, idle, 101);
  const started = model.publish(both, 'ready', 101, device);
  assert.equal(started?.kind, 'update');
  assert.equal(started.avatarPng, workPng);
  assert.equal(model.publish([b, a], 'ready', 102, device), undefined);
  model.complete(model.receive(second)!, waiting, 103);
  const mixed = model.publish(both, 'ready', 104, device);
  assert.equal(mixed?.kind, 'update');
  assert.equal(mixed.avatarPng, waitPng);
  assert.equal(mixed.observedAt, 100);
  assert.equal(model.owner(), undefined);
  const reset = model.publish(both, 'ready', 105, personal, () => defaultPng);
  assert.equal(reset?.kind, 'update');
  assert.equal(reset.avatarPng, defaultPng);
  model.complete(model.receive(first)!, idle, 106);
  const switched = model.publish(both, 'ready', 107, device);
  assert.equal(switched?.kind, 'update');
  assert.equal(switched.avatarPng, waitPng);
  assert.deepEqual(model.owner(), { rootId: b.rootId, generation: b.generation });
  const automatic = model.publish(both, 'ready', 108, personal, () => defaultPng);
  assert.equal(automatic?.kind, 'update');
  assert.equal(automatic.avatarPng, defaultPng);
  assert.equal(automatic.observedAt, 103);
  assert.deepEqual(model.publish(both, 'ready', 406, device), { kind: 'clear' });
});

test('preset updates replace photos with only a bundle ID without renewing freshness', () => {
  const model = liveActivityModel();
  const [{ host }] = model.reconcile(environment([a], [a]))!.start;
  model.complete(model.receive(host)!, catalogHead(page('1', [row('x', 'working')])), 100);
  const photo = { ...a, kind: 'custom' as const, thumbnail: () => [7, 8] };
  const first = model.publish([a], 'ready', 100, photo);
  assert.equal(first?.kind, 'update');
  assert.deepEqual(first.avatarPng, [7, 8]);
  const local = { kind: 'device' as const, thumbnail: () => 29 };
  const fixed = model.publish([a], 'ready', 101, local);
  assert.equal(fixed?.kind, 'update');
  assert.equal(fixed.avatarPreset, 29);
  assert.ok(!('avatarPng' in fixed));
  assert.equal(fixed.observedAt, 100);
  assert.equal(model.publish([a], 'ready', 102, local), undefined);
  const next = model.publish([a], 'ready', 103, { ...a, kind: 'preset', thumbnail: () => 64 });
  assert.equal(next?.kind, 'update');
  assert.equal(next.avatarPreset, 64);
  assert.equal(next.observedAt, 100);
  const concealed = model.publish([a], 'loading', 104, photo, () => 1);
  assert.equal(concealed?.kind, 'update');
  assert.equal(concealed.avatarPreset, undefined);
  assert.ok(!('avatarPng' in concealed));
  const recovered = model.publish([a], 'ready', 399, local);
  assert.equal(recovered?.kind, 'update');
  assert.equal(recovered.avatarPreset, 29);
  assert.equal(recovered.observedAt, 100);
  assert.deepEqual(model.publish([a], 'ready', 400, local), { kind: 'clear' });
});

test('a lost inbox, generation, connection or authorization removes portraits without requesting another image', () => {
  const work = catalogHead(page('w', [row('task', 'working'), row('approve', 'waiting')]));
  for (const kind of ['device', 'custom'] as const) {
    const model = liveActivityModel();
    const [{ host: first }] = model.reconcile(environment([a], [a]))!.start;
    model.complete(model.receive(first)!, work, 100);
    const art = { ...a, kind, thumbnail: () => [3] };
    const firstFrame = model.publish([a], 'ready', 100, art);
    assert.equal(firstFrame?.kind, 'update');
    assert.deepEqual(firstFrame.avatarPng, [3]);
    const forbidden = () => assert.fail('untrusted portrait source');
    const partial = model.publish(
      [{ ...a, pendingReady: false }],
      'ready',
      101,
      { ...art, thumbnail: forbidden },
      forbidden,
    );
    assert.equal(partial?.kind, 'update');
    assert.equal(partial.waiting, 0);
    assert.equal(partial.avatarPng, undefined);
    assert.equal(model.owner(), undefined);
    model.publish([a], 'ready', 102, art);
    const peer = host('a', 2);
    const [{ host: next }] = model.reconcile(environment([peer], [peer]))!.start;
    assert.deepEqual(model.publish([peer], 'ready', 103, { ...art, thumbnail: forbidden }), {
      kind: 'hidePortrait',
    });
    assert.equal(model.publish([peer], 'ready', 103, art), undefined);
    model.complete(model.receive(next)!, work, 104);
    const replacement = model.publish([peer], 'ready', 105, art);
    assert.equal(replacement?.kind, 'update');
    assert.deepEqual(replacement.avatarPng, kind === 'device' ? [3] : undefined);
    assert.ok(model.reconcile(environment([a], []))!.clear);
    assert.equal(model.owner(), undefined);
    assert.equal(model.publish([], 'ready', 106, art), undefined);
    assert.ok(model.reconcile(environment([a], [peer], 'accessDenied', true))!.clear);
    assert.equal(
      model.publish([peer], 'accessDenied', 107, { ...art, thumbnail: forbidden }),
      undefined,
    );
  }
});

test('an offline peer permits a saved device portrait but never a computer portrait', () => {
  const model = liveActivityModel();
  const [{ host: first }] = model.reconcile(environment([a, b], [a]))!.start;
  const hidden = [
    row('secret', 'waiting', { incognito: true }),
    row('old', 'working', { archived: true }),
  ];
  const device = {
    kind: 'device' as const,
    thumbnail: () => assert.fail('device photo requested'),
  };
  model.complete(
    model.receive(first)!,
    catalogHead(page('1', [row('task', 'working'), ...hidden])),
    100,
  );
  const pinned = { kind: 'device' as const, thumbnail: () => 29 };
  assert.deepEqual(model.publish([a], 'ready', 101, pinned), {
    avatarSource: 'device',
    avatarPreset: 29,
    kind: 'update',
    running: 1,
    waiting: 0,
    observedAt: 100,
    partial: true,
    offlineWaiting: false,
  });
  assert.equal(model.owner(), undefined);
  const computer = { ...a, kind: 'preset' as const, thumbnail: () => 29 };
  const automatic = model.publish([a], 'ready', 102, computer);
  assert.equal(automatic?.kind, 'update');
  assert.equal(automatic.avatarSource, undefined);
  assert.equal(automatic.avatarPreset, undefined);
  assert.equal(automatic.avatarPng, undefined);
  const [{ host: peer }] = model.reconcile(environment([a, b], [a, b]))!.start;
  model.complete(model.receive(peer)!, catalogHead(page('2', [])), 103);
  const complete = model.publish([a, b], 'ready', 103, computer);
  assert.equal(complete?.kind, 'update');
  assert.equal(complete.avatarPreset, 29);
  assert.equal(complete.avatarSource, 'automatic');
  assert.equal(complete.observedAt, 100);
  model.complete(model.receive(first)!, catalogHead(page('3', hidden)), 104);
  const idle = model.publish([a, b], 'ready', 104, device);
  assert.equal(idle?.kind, 'update');
  assert.equal(idle.running + idle.waiting, 0);
  assert.equal(idle.avatarPreset, undefined);
  assert.equal(idle.avatarPng, undefined);
});

test('changing a pinned photo on a partial card does not renew it or expose automatic artwork', () => {
  const model = liveActivityModel();
  const [{ host: first }] = model.reconcile(environment([a, b], [a, b]))!.start;
  model.complete(model.receive(first)!, catalogHead(page('1', [row('ask', 'waiting')])), 100);
  const photo = { kind: 'device' as const, thumbnail: () => [7, 8] };
  const preset = { kind: 'device' as const, thumbnail: () => 64 };
  const card = model.publish([a, b], 'ready', 101, preset);
  assert.equal(card?.kind, 'update');
  assert.equal(card.avatarPreset, 64);
  assert.equal(card.avatarSource, 'device');
  const render = model.publish([a, b], 'ready', 102, {
    kind: 'device',
    thumbnail: () => undefined,
  });
  assert.equal(render?.kind, 'update');
  assert.equal(render.avatarPreset, undefined);
  assert.equal(render.avatarSource, undefined);
  const updated = model.publish([a, b], 'ready', 103, photo);
  assert.deepEqual(updated, {
    kind: 'update',
    running: 0,
    waiting: 1,
    partial: true,
    offlineWaiting: false,
    observedAt: 100,
    avatarSource: 'device',
    avatarPng: [7, 8],
  });
  const forbidden = () => assert.fail('automatic artwork requested');
  const reset = model.publish(
    [a, b],
    'ready',
    104,
    { ...a, kind: 'custom', thumbnail: forbidden },
    forbidden,
  );
  assert.equal(reset?.kind, 'update');
  assert.equal(reset.avatarSource, undefined);
  assert.equal(reset.avatarPng, undefined);
  assert.equal(reset.avatarPreset, undefined);
  assert.equal(reset.observedAt, 100);
  assert.deepEqual(model.publish([a, b], 'ready', 105, photo), updated);
  model.reconcile(environment([a, b], [b]));
  const hidden = {
    kind: 'device' as const,
    thumbnail: () => assert.fail('read without fresh work'),
  };
  assert.deepEqual(model.publish([b], 'ready', 106, hidden), { kind: 'hidePortrait' });
  assert.ok(model.reconcile(environment([a, b], [b], 'accessDenied', true))!.clear);
  assert.equal(model.publish([b], 'accessDenied', 107, hidden), undefined);
});

test('only fresh, non-private work can reveal device artwork beside an unsynced peer', () => {
  const model = liveActivityModel();
  const [{ host: first }, { host: peer }] = model.reconcile(environment([a, b], [a, b]))!.start;
  model.complete(model.receive(first)!, catalogHead(page('1', [row('task', 'working')])), 100);
  model.complete(
    model.receive(peer)!,
    catalogHead(
      page('2', [row('private', 'working', { incognito: true }), row('approval', 'waiting')]),
    ),
    150,
  );
  const peers = [a, { ...b, pendingReady: false }];
  const pinned = { kind: 'device' as const, thumbnail: () => [42] };
  const card = model.publish(peers, 'ready', 399, pinned);
  assert.equal(card?.kind, 'update');
  assert.deepEqual(card.avatarPng, [42]);
  assert.equal(card.waiting, 0);
  const hidden = {
    kind: 'device' as const,
    thumbnail: () => assert.fail('expired or unverified source'),
  };
  const expired = model.publish(peers, 'ready', 400, hidden);
  assert.equal(expired?.kind, 'update');
  assert.equal(expired.running + expired.waiting, 0);
  assert.equal(expired.avatarPng, undefined);
  assert.deepEqual(model.publish(peers, 'ready', 450, hidden), { kind: 'clear' });
});

test('an unverified directory cannot vouch for mirrored work or reveal a saved photo', () => {
  const model = liveActivityModel();
  const [{ host: first }] = model.reconcile(
    environment([{ ...a, mirrored: true }, b], [a], 'loading'),
  )!.start;
  model.complete(model.receive(first)!, catalogHead(page('1', [row('task', 'working')])), 100);
  const hidden = { kind: 'device' as const, thumbnail: () => assert.fail('unverified directory') };
  const pending = model.publish([a], 'loading', 101, hidden);
  assert.equal(pending?.kind, 'update');
  assert.equal(pending.avatarSource, undefined);
  assert.equal(model.publish([a], 'unavailable', 102, hidden), undefined);
  const verified = model.publish([a], 'ready', 103, { kind: 'device', thumbnail: () => [1] });
  assert.equal(verified?.kind, 'update');
  assert.equal(verified.partial, true);
  assert.deepEqual(verified.avatarPng, [1]);
  assert.equal(verified.observedAt, 100);
});

test('automatic groups count active hosts once and send only waiting-first built-ins', () => {
  const model = liveActivityModel();
  const all = [a, b, host('third'), host('fourth'), host('hidden')];
  const { start } = model.reconcile(environment(all, all))!;
  for (const [index, entry] of start.entries()) {
    const rows = [row('title', index === 3 ? 'waiting' : 'working', { incognito: index === 4 })];
    if (!index) rows.push(row('another', 'working'));
    model.complete(model.receive(entry.host)!, catalogHead(page('1', rows)), 100);
  }
  let preset = 64;
  const resolve = ({ rootId }: { rootId: string }) => (rootId === 'fourth' ? preset : 1);
  const publish = () =>
    model.publish(
      [...all, a],
      'ready',
      102,
      undefined,
      () => assert.fail('single portrait'),
      resolve,
    );
  assert.deepEqual(publish(), {
    kind: 'update',
    running: 4,
    waiting: 1,
    observedAt: 100,
    partial: false,
    offlineWaiting: false,
    hostGroup: { count: 4, waiting: 1, presets: [64, 1, 1] },
  });
  assert.equal(publish(), undefined);
  preset = 29;
  const changed = publish();
  assert.equal(changed?.kind, 'update');
  assert.deepEqual(changed.hostGroup?.presets, [29, 1, 1]);
  assert.equal(changed.observedAt, 100);
  const fixed = model.publish(
    all,
    'ready',
    103,
    { kind: 'device', thumbnail: () => [9] },
    undefined,
    resolve,
  );
  assert.equal(fixed?.kind, 'update');
  assert.deepEqual(fixed.avatarPng, [9]);
  assert.equal(fixed.hostGroup, undefined);
  const partial = model.publish(all, 'loading', 104, undefined, undefined, () =>
    assert.fail('partial group'),
  );
  assert.equal(partial?.kind, 'update');
  assert.equal(partial.hostGroup, undefined);
  assert.deepEqual(model.selected(), []);
  for (const count of [3, 2]) {
    model.complete(model.receive(start[count].host)!, catalogHead(page('2', [])), 101);
    const update = publish();
    assert.equal(update?.kind, 'update');
    assert.deepEqual(update.hostGroup, { count, waiting: 0, presets: Array(count).fill(1) });
  }
  const next = all.map(({ rootId }) => host(rootId, 2));
  model.reconcile(environment(next, next));
  assert.deepEqual(model.publish(next, 'ready', 105, undefined, undefined, resolve), {
    kind: 'hidePortrait',
  });
});

test('expanded tasks require consent and complete public workers; counts and observation are independent', () => {
  const model = liveActivityModel();
  const devices = [
    { ...a, hostName: 'Studio' },
    { ...b, hostName: '笔记本' },
  ];
  const { start } = model.reconcile(environment(devices, devices))!;
  const worker = (rootId: string, sessionId: string, waiting = false) => ({
    rootId,
    sessionId,
    waiting,
    working: !waiting,
    adopted: false,
    archived: false,
    failed: false,
    title: 'session secret',
    preview: 'preview secret',
    updatedAt: 1,
  });
  const shared = [worker('a', 'first'), worker('b', 'second', true)];
  const other = [worker('b', 'first')];
  const lookup = (rootId: string, id: string) => {
    const members = rootId === 'b' && id === 'first' ? other : shared;
    const member = members.find((m) => m.sessionId === id && m.rootId === rootId);
    if (!member) return;
    return {
      managerRootId: members === shared ? 'a' : 'b',
      member,
      item: {
        id: 'same',
        title: members === shared ? 'Release' : '检查🚀'.repeat(20),
        mode: 'delegated' as const,
        bucket: 'in_progress' as const,
        members,
        mutedNeedsYou: false,
        openChoices: [],
        updatedAt: members === shared ? 1 : 2,
      },
      availability: { hasActiveMember: true, canHandOff: true },
    };
  };
  const publish = (enabled = true, hosts = devices) =>
    model.publish(
      hosts,
      undefined,
      101,
      { kind: 'device', thumbnail: () => 3 },
      undefined,
      undefined,
      enabled ? lookup : undefined,
    );
  const complete = (index: number, rows: AgentSession[]) =>
    model.complete(model.receive(start[index].host)!, catalogHead(page('1', rows)), 100);
  complete(0, [
    row('first', 'working', { incognito: false }),
    row('baka', 'working', { incognito: false }),
  ]);
  complete(1, [
    row('first', 'working', { incognito: false }),
    row('second', 'waiting', { incognito: false }),
  ]);
  const off = publish(false);
  assert.equal(off?.kind, 'update');
  assert.equal('tasks' in off, false);
  const on = publish();
  assert.equal(on?.kind, 'update');
  assert.deepEqual(on.tasks?.[0], { title: 'Release', computer: '笔记本', waiting: true });
  assert.equal(on.tasks?.length, 2);
  assert.ok(Buffer.byteLength(on.tasks![1].title) <= 48);
  assert.equal(on.tasks![1].waiting, false);
  assert.deepEqual({ ...off, tasks: on.tasks }, on);
  assert.doesNotMatch(JSON.stringify(on), /secret/);
  assert.deepEqual(publish(false), off);
  assert.deepEqual(publish(), on);
  assert.deepEqual(publish(true, [{ ...devices[0], pendingReady: false }, devices[1]]), off);
  assert.deepEqual(publish(), on);
  const late = model.receive(start[0].host)!;
  complete(0, [row('first', 'working', { incognito: true })]);
  const filtered = publish();
  assert.equal(filtered?.kind, 'update');
  assert.equal(filtered.tasks?.length, 1);
  assert.equal(filtered.tasks?.[0].waiting, false);
  assert.equal(
    model.complete(
      late,
      catalogHead(page('2', [row('first', 'working', { incognito: false })])),
      101,
    ),
    false,
  );
  assert.equal(publish(), undefined);
  const reconnect = devices.map((h) => ({ ...h, generation: 2 }));
  model.reconcile(environment(devices, reconnect));
  assert.deepEqual(publish(true, reconnect), { kind: 'hidePortrait' });
});

test('a single computer drops expanded names on missing mappings, ambiguous privacy and unsafe titles', () => {
  const model = liveActivityModel();
  const device = { ...a, hostName: 'Desk' };
  const { host } = model.reconcile(environment([device], [device]))!.start[0];
  const complete = (extra = {}) =>
    model.complete(model.receive(host)!, catalogHead(page('1', [row('w', 'working', extra)])), 100);
  const member = {
    sessionId: 'w',
    rootId: 'a',
    title: 'chat secret',
    working: true,
    waiting: false,
    archived: false,
    adopted: false,
    failed: false,
    updatedAt: 10,
  };
  const publish = (title?: string) =>
    model.publish([device], undefined, 101, undefined, undefined, undefined, () =>
      title
        ? {
            managerRootId: 'a',
            member,
            item: {
              id: 'item',
              mode: 'delegated',
              bucket: 'in_progress',
              title,
              members: [member],
              openChoices: [],
              mutedNeedsYou: false,
              updatedAt: 10,
            },
            availability: { hasActiveMember: true, canHandOff: true },
          }
        : undefined,
    );
  complete();
  const safe = publish('Build');
  assert.equal(safe?.kind, 'update');
  assert.equal('tasks' in safe, false);
  complete({ incognito: false });
  for (const unsafe of [
    undefined,
    '',
    '/Users/secret',
    'git status',
    'make --token',
    'C:\\secret',
    'multi\nline',
  ]) {
    assert.deepEqual(publish('Build'), {
      ...safe,
      tasks: [{ title: 'Build', computer: 'Desk', waiting: false }],
    });
    assert.deepEqual(publish(unsafe), safe);
  }
});
