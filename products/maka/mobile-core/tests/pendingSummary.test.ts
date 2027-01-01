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
import {
  pendingDirectoryNotice,
  pendingBadgeText,
  pendingRows,
  summarizePending,
} from '../app/state/pendingSummary.ts';

test('only a complete directory and synced computers can confirm zero', () => {
  const empty = { kind: 'ready', count: 0 } as const;
  const unknown = { kind: 'unknown' } as const;
  assert.equal(summarizePending([], false).kind, 'unknown');
  assert.equal(summarizePending([unknown], true).kind, 'unknown');
  assert.equal(summarizePending([empty], false).kind, 'partial');
  assert.equal(summarizePending([empty, unknown], true).kind, 'partial');
  assert.deepEqual(summarizePending([empty], true), { kind: 'ready', count: 0 });
});

test('cached requests are never counted as confirmed, regardless of host order', () => {
  const hosts = [
    { kind: 'ready', count: 2 },
    { kind: 'failed', cached: 3 },
    { kind: 'refreshing', cached: 1 },
    { kind: 'unknown' },
  ] as const;
  for (const order of [hosts, [...hosts].reverse()]) {
    const summary = summarizePending(order, true);
    assert.deepEqual(summary, { kind: 'failed', count: 2, cached: 4, ready: 1, unsynced: 3 });
    assert.equal(pendingBadgeText(summary, String), '2+');
  }
  assert.equal(summarizePending([{ kind: 'failed', cached: 0 }], true).kind, 'failed');
});

test('only positive counts receive numeric badges', () => {
  const badge = (count: number, complete: boolean) =>
    pendingBadgeText(summarizePending([{ kind: 'ready', count }], complete), String);
  assert.equal(pendingBadgeText(summarizePending([], false), String), undefined);
  assert.equal(badge(0, true), undefined);
  assert.equal(badge(0, false), undefined);
  const failed = summarizePending([{ kind: 'failed', cached: 4 }], true);
  assert.equal(pendingBadgeText(failed, String), undefined);
  assert.equal(badge(2, false), '2+');
  assert.equal(badge(99, true), '99');
  assert.equal(badge(105, true), '99+');
  assert.equal(badge(105, false), '99+');
});

test('offline and failed rows stay read-only until recovery and retain chronological order', () => {
  const items = [
    { rootId: 'failed', key: 'new' },
    { rootId: 'ready', key: 'ok' },
    { rootId: 'offline', key: 'old' },
  ];
  assert.deepEqual(pendingRows(items, [{ rootId: 'failed' }, { rootId: 'offline' }]), {
    live: [items[1]],
    cached: [items[0], items[2]],
  });
  assert.deepEqual(pendingRows(items, items), { live: [], cached: items });
  assert.deepEqual(pendingRows(items, []), { live: items, cached: [] });
});

test('a paired computer does not require the directory, including a dual-source root', () => {
  const paired = { rootId: 'mac', paired: true };
  for (const host of [paired, { ...paired, mirrored: true }]) {
    assert.equal(pendingDirectoryNotice('unavailable', [host], []), undefined);
    assert.equal(pendingDirectoryNotice('unavailable', [host], [host]), 'blocking');
    assert.equal(pendingDirectoryNotice('accessDenied', [host], []), 'source');
  }
  const summary = summarizePending([{ kind: 'ready', count: 0 }], false);
  assert.equal(summary.kind, 'partial');
  assert.equal(pendingBadgeText(summary, String), undefined);
});

test('a missing server-only computer keeps a scoped retry alongside live paired requests', () => {
  const direct = { rootId: 'mac', paired: true };
  const server = { rootId: 'pc', paired: false, mirrored: true };
  const both = [direct, server];
  assert.equal(pendingDirectoryNotice('unavailable', [], []), 'blocking');
  assert.equal(pendingDirectoryNotice('unavailable', [server], [server]), 'blocking');
  assert.equal(pendingDirectoryNotice('unavailable', [server], []), 'source');
  assert.equal(pendingDirectoryNotice('unavailable', both, [server]), 'source');
  assert.equal(pendingDirectoryNotice('unavailable', both, [direct]), 'source');
  assert.equal(pendingDirectoryNotice('unavailable', both, []), undefined);
  for (const sync of [undefined, 'loading', 'ready'] as const)
    assert.equal(pendingDirectoryNotice(sync, both, [server]), undefined);
});
