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
import {
  applyOptimisticMarkRead,
  findKnownSession,
  isStaleUnreadSnapshot,
  mergeMountedCatalogHead,
  resolveAuthoritativeCatalogRow,
  shouldApplyAuthoritativeSession,
  updateMountedCatalogStatus,
} from '../app/catalogStatus.ts';
import { isKnownSessionNewerRead } from '../app/timelineMarksCore.ts';

function row(id, overrides = {}) {
  return {
    id,
    revision: 1,
    title: `Session ${id}`,
    updatedAt: 1000,
    pinned: false,
    archived: false,
    groupId: null,
    parentTitle: null,
    activity: 'idle',
    hasActiveChildren: false,
    hasUnread: false,
    tailMessageId: null,
    lastReadMessageId: null,
    lastRunTerminal: null,
    ...overrides,
  };
}

test('a room rename or revocation updates a waiting member without a session edit', () => {
  const member = row('agent', { activity: 'waiting' });
  const joined = { ...member, homeRoomSessionId: 'joined-room', homeRoomTitle: 'Old' };
  const mounted = new Map([['agent', joined]]);
  updateMountedCatalogStatus(mounted, [{ ...joined, homeRoomTitle: 'Renamed' }]);
  assert.equal(mounted.get('agent').homeRoomTitle, 'Renamed');
  updateMountedCatalogStatus(mounted, [member]);
  assert.deepEqual(mounted.get('agent'), member);
});

test('updateMountedCatalogStatus tracks Room unreadCount and muted updates', () => {
  const room = row('room', { kind: 'room', unreadCount: 3, muted: false });
  const mounted = new Map([['room', room]]);

  assert.equal(updateMountedCatalogStatus(mounted, [{ ...room, unreadCount: 2 }]), true);
  assert.equal(mounted.get('room').unreadCount, 2);

  assert.equal(
    updateMountedCatalogStatus(mounted, [{ ...room, unreadCount: 2, muted: true }]),
    true,
  );
  assert.equal(mounted.get('room').muted, true);

  assert.equal(
    updateMountedCatalogStatus(mounted, [{ ...room, unreadCount: 2, muted: true }]),
    false,
  );
});

test('mergeMountedCatalogHead surfaces new sessions and renames without shrinking mounted tail', () => {
  const mounted = new Map([
    ['s2', row('s2', { title: 'Old title', updatedAt: 900 })],
    ['s3', row('s3', { updatedAt: 800 })],
    ['s4', row('s4', { updatedAt: 700 })],
  ]);

  const changed = mergeMountedCatalogHead(mounted, [
    row('s1', { title: 'Brand new', activity: 'working', updatedAt: 2000 }),
    row('s2', { title: 'Renamed', revision: 2, updatedAt: 900 }),
  ]);

  assert.equal(changed, true);
  assert.deepEqual([...mounted.keys()], ['s1', 's2', 's3', 's4']);
  assert.equal(mounted.get('s1')?.title, 'Brand new');
  assert.equal(mounted.get('s2')?.title, 'Renamed');
  assert.equal(mounted.get('s4')?.id, 's4');

  const noop = mergeMountedCatalogHead(mounted, [
    row('s1', { title: 'Brand new', activity: 'working', updatedAt: 2000 }),
    row('s2', { title: 'Renamed', revision: 2, updatedAt: 900 }),
  ]);
  assert.equal(noop, false);
});

test('mergeMountedCatalogHead removes deleted, archived, or unpinned head rows instead of pushing them to tail', () => {
  const mounted = new Map([
    ['s1', row('s1', { pinned: true, updatedAt: 1000 })],
    ['s2', row('s2', { updatedAt: 900 })],
    ['s3', row('s3', { updatedAt: 800 })],
    ['s4', row('s4', { updatedAt: 700 })],
  ]);

  // s1 was deleted/archived/unpinned; head now begins with s2, s3.
  const changed = mergeMountedCatalogHead(mounted, [
    row('s2', { updatedAt: 900 }),
    row('s3', { updatedAt: 800 }),
  ]);

  assert.equal(changed, true);
  assert.deepEqual([...mounted.keys()], ['s2', 's3', 's4']);
});

test('mergeMountedCatalogHead keeps tail intact when a tail row bubbles into head and drops stale pinned rows', () => {
  const mounted = new Map([
    ['s1', row('s1', { updatedAt: 1000 })],
    ['s2', row('s2', { updatedAt: 900 })],
    ['s3', row('s3', { updatedAt: 800 })],
    ['s4', row('s4', { updatedAt: 700 })],
  ]);

  // s3 bubbled to top with a new updatedAt; s1 stayed stable at position 2 of head.
  const bubbled = mergeMountedCatalogHead(mounted, [
    row('s3', { updatedAt: 2000, activity: 'working' }),
    row('s1', { updatedAt: 1000 }),
  ]);
  assert.equal(bubbled, true);
  assert.deepEqual([...mounted.keys()], ['s3', 's1', 's2', 's4']);

  // Even if every incoming head row is brand new (cutoff = -1), an old pinned
  // row must not be appended after unpinned incoming head rows.
  const pinnedMounted = new Map([
    ['p1', row('p1', { pinned: true, updatedAt: 500 })],
    ['u1', row('u1', { pinned: false, updatedAt: 400 })],
  ]);
  const replaced = mergeMountedCatalogHead(pinnedMounted, [
    row('n1', { pinned: false, updatedAt: 3000 }),
  ]);
  assert.equal(replaced, true);
  assert.deepEqual([...pinnedMounted.keys()], ['n1', 'u1']);
});

test('mergeMountedCatalogHead does not prune untouched tail rows after a continuation updates a later tail row', () => {
  // Mounted: 2 pinned head rows (s1, s2) + 4 tail rows (s3..s6).
  const mounted = new Map([
    ['s1', row('s1', { pinned: true, updatedAt: 1000 })],
    ['s2', row('s2', { pinned: true, updatedAt: 900 })],
    ['s3', row('s3', { updatedAt: 800 })],
    ['s4', row('s4', { updatedAt: 700 })],
    ['s5', row('s5', { updatedAt: 600 })],
    ['s6', row('s6', { updatedAt: 500 })],
  ]);

  // Earlier continuation refreshed s5 in place without moving its Map slot.
  assert.equal(
    updateMountedCatalogStatus(mounted, [row('s5', { updatedAt: 2000, activity: 'working' })]),
    true,
  );

  // s2 unpinned; new head page (size 2) is [s1, s5]. Untouched tail rows s3, s4, s6 must survive
  // while stale pinned s2 is dropped.
  const changed = mergeMountedCatalogHead(mounted, [
    row('s1', { pinned: true, updatedAt: 1000 }),
    row('s5', { updatedAt: 2000, activity: 'working' }),
  ]);
  assert.equal(changed, true);
  assert.deepEqual([...mounted.keys()], ['s1', 's5', 's3', 's4', 's6']);
});

test('mergeMountedCatalogHead prunes archived last row of previous head without dropping tail rows', () => {
  // Mounted: unpinned head (s1, s2, s3) + tail (s4, s5, s6).
  const mounted = new Map([
    ['s1', row('s1', { updatedAt: 1000 })],
    ['s2', row('s2', { updatedAt: 900 })],
    ['s3', row('s3', { updatedAt: 800 })],
    ['s4', row('s4', { updatedAt: 700 })],
    ['s5', row('s5', { updatedAt: 600 })],
    ['s6', row('s6', { updatedAt: 500 })],
  ]);

  // Only s3 (last row of previous head) was archived; s4 shifts into the new head.
  const changed = mergeMountedCatalogHead(
    mounted,
    [row('s1', { updatedAt: 1000 }), row('s2', { updatedAt: 900 }), row('s4', { updatedAt: 700 })],
    3,
  );
  assert.equal(changed, true);
  assert.deepEqual([...mounted.keys()], ['s1', 's2', 's4', 's5', 's6']);
});

test('mergeMountedCatalogHead keeps displaced head row when an in-place-refreshed tail row bubbles into head', () => {
  const mounted = new Map([
    ['s1', row('s1', { pinned: true, updatedAt: 1000 })],
    ['s2', row('s2', { pinned: true, updatedAt: 900 })],
    ['s3', row('s3', { updatedAt: 800 })],
    ['s4', row('s4', { updatedAt: 700 })],
    ['s5', row('s5', { updatedAt: 600 })],
  ]);

  assert.equal(
    updateMountedCatalogStatus(mounted, [row('s5', { updatedAt: 2000, activity: 'working' })]),
    true,
  );

  // s5 bubbles into head [s1, s2, s5], pushing still-live s3 to page 2.
  // s3 must remain mounted in the tail instead of being pruned as a deleted head row.
  const changed = mergeMountedCatalogHead(
    mounted,
    [
      row('s1', { pinned: true, updatedAt: 1000 }),
      row('s2', { pinned: true, updatedAt: 900 }),
      row('s5', { updatedAt: 2000, activity: 'working' }),
    ],
    3,
  );
  assert.equal(changed, true);
  assert.deepEqual([...mounted.keys()], ['s1', 's2', 's5', 's3', 's4']);
});

test('updateMountedCatalogStatus refreshes mounted metadata and status without inserting unknown rows', () => {
  const mounted = new Map([['s2', row('s2', { title: 'Before', activity: 'idle' })]]);

  const changed = updateMountedCatalogStatus(mounted, [
    row('s2', { title: 'After', revision: 2, activity: 'working' }),
    row('s99', { title: 'Unmounted' }),
  ]);

  assert.equal(changed, true);
  assert.deepEqual([...mounted.keys()], ['s2']);
  assert.equal(mounted.get('s2')?.title, 'After');
  assert.equal(mounted.get('s2')?.activity, 'working');
});

test('applyOptimisticMarkRead clears matching unread immediately without hiding newer replies', () => {
  const unreadRow = row('s1', {
    revision: 5,
    hasUnread: true,
    unreadCount: 2,
    tailMessageId: 'm-2',
  });
  const cleared = applyOptimisticMarkRead(unreadRow, { revision: 5, tailMessageId: 'm-2' });
  assert.equal(cleared.hasUnread, false);
  assert.equal(cleared.unreadCount, 0);

  // Rolling back simply drops the optimistic target and reveals the underlying unread row again.
  assert.equal(applyOptimisticMarkRead(unreadRow, undefined).hasUnread, true);

  // A newer tail message or newer revision arriving mid-flight is never masked.
  const newerTail = row('s1', {
    revision: 5,
    hasUnread: true,
    unreadCount: 1,
    tailMessageId: 'm-3',
  });
  assert.equal(
    applyOptimisticMarkRead(newerTail, { revision: 5, tailMessageId: 'm-2' }).hasUnread,
    true,
  );
  const newerRev = row('s1', {
    revision: 6,
    hasUnread: true,
    unreadCount: 1,
    tailMessageId: 'm-2',
  });
  assert.equal(
    applyOptimisticMarkRead(newerRev, { revision: 5, tailMessageId: 'm-2' }).hasUnread,
    true,
  );
});

test('resolveAuthoritativeCatalogRow blocks same-revision stale unread snapshots and clears once caught up', () => {
  // Real backend markRead keeps session revision unchanged while advancing lastReadMessageId.
  const authoritative = row('s1', {
    revision: 5,
    hasUnread: false,
    unreadCount: 0,
    tailMessageId: 'm-2',
    lastReadMessageId: 'm-2',
  });

  // In-flight pre-markRead catalog snapshot at the same revision 5 cannot bounce unread back.
  const staleSameRev = row('s1', {
    revision: 5,
    hasUnread: true,
    unreadCount: 1,
    tailMessageId: 'm-2',
    lastReadMessageId: 'm-1',
  });
  assert.equal(isStaleUnreadSnapshot(staleSameRev, authoritative), true);
  const blockedSameRev = resolveAuthoritativeCatalogRow(staleSameRev, authoritative);
  assert.equal(blockedSameRev.superseded, false);
  assert.equal(blockedSameRev.row.hasUnread, false);
  assert.equal(blockedSameRev.row.lastReadMessageId, 'm-2');

  // Strictly older revision is also blocked.
  const staleLowerRev = row('s1', {
    revision: 4,
    hasUnread: true,
    unreadCount: 1,
    tailMessageId: 'm-2',
    lastReadMessageId: 'm-1',
  });
  const blockedLowerRev = resolveAuthoritativeCatalogRow(staleLowerRev, authoritative);
  assert.equal(blockedLowerRev.superseded, false);
  assert.equal(blockedLowerRev.row.revision, 5);

  // Caught-up read snapshot at the same revision clears the authoritative override.
  const caughtUpRead = row('s1', {
    revision: 5,
    hasUnread: false,
    unreadCount: 0,
    tailMessageId: 'm-2',
    lastReadMessageId: 'm-2',
  });
  const cleared = resolveAuthoritativeCatalogRow(caughtUpRead, authoritative);
  assert.equal(cleared.superseded, true);
  assert.equal(cleared.row.hasUnread, false);

  // A genuinely new unread reply m-3 at the same revision 5 passes through immediately.
  const freshUnread = row('s1', {
    revision: 5,
    hasUnread: true,
    unreadCount: 1,
    tailMessageId: 'm-3',
    lastReadMessageId: 'm-2',
  });
  assert.equal(isStaleUnreadSnapshot(freshUnread, authoritative), false);
  const accepted = resolveAuthoritativeCatalogRow(freshUnread, authoritative);
  assert.equal(accepted.superseded, true);
  assert.equal(accepted.row.hasUnread, true);
  assert.equal(accepted.row.tailMessageId, 'm-3');
});

test('shouldApplyAuthoritativeSession rejects a late markRead reply after a newer unread message arrives at the same revision', () => {
  const withNewMessage = row('s1', {
    revision: 5,
    hasUnread: true,
    unreadCount: 1,
    tailMessageId: 'm-3',
    lastReadMessageId: 'm-2',
  });
  const staleMarkReadReply = row('s1', {
    revision: 5,
    hasUnread: false,
    unreadCount: 0,
    tailMessageId: 'm-2',
    lastReadMessageId: 'm-2',
  });
  assert.equal(shouldApplyAuthoritativeSession(withNewMessage, staleMarkReadReply), false);

  // Matching tail markRead reply at the same revision is accepted.
  const matchingExisting = row('s1', {
    revision: 5,
    hasUnread: true,
    unreadCount: 1,
    tailMessageId: 'm-2',
    lastReadMessageId: 'm-1',
  });
  assert.equal(shouldApplyAuthoritativeSession(matchingExisting, staleMarkReadReply), true);
});

test('shouldApplyAuthoritativeSession accepts manual markRead settling a newer server tail while still rejecting late older replies', () => {
  const localAtM2 = row('s1', {
    revision: 5,
    updatedAt: 1000,
    hasUnread: true,
    unreadCount: 1,
    tailMessageId: 'm-2',
    lastReadMessageId: 'm-1',
  });
  // Manual markRead omits messageId, so the Host may settle a newer tail m-3 that arrived on server.
  const manualSettledM3 = row('s1', {
    revision: 5,
    updatedAt: 2000,
    hasUnread: false,
    unreadCount: 0,
    tailMessageId: 'm-3',
    lastReadMessageId: 'm-3',
  });
  assert.equal(
    shouldApplyAuthoritativeSession(localAtM2, manualSettledM3, {
      expectedTailMessageId: 'm-2',
    }),
    true,
  );
  // Even when m-2 and m-3 share the same millisecond timestamp, matching baseline accepts the reply.
  const manualSettledM3SameMs = { ...manualSettledM3, updatedAt: 1000 };
  assert.equal(
    shouldApplyAuthoritativeSession(localAtM2, manualSettledM3SameMs, {
      expectedTailMessageId: 'm-2',
    }),
    true,
  );
  // A stale catalog push from m-2 (older updatedAt) cannot bounce unread back after m-3 was read.
  const staleM2Push = resolveAuthoritativeCatalogRow(localAtM2, manualSettledM3);
  assert.equal(staleM2Push.superseded, false);
  assert.equal(staleM2Push.row.hasUnread, false);
  assert.equal(staleM2Push.row.tailMessageId, 'm-3');

  // Conversely, when local already advanced to m-3, a late markRead reply for m-2 is still rejected.
  const localAtM3 = row('s1', {
    revision: 5,
    updatedAt: 2000,
    hasUnread: true,
    unreadCount: 1,
    tailMessageId: 'm-3',
    lastReadMessageId: 'm-2',
  });
  const lateM2Reply = row('s1', {
    revision: 5,
    updatedAt: 1000,
    hasUnread: false,
    unreadCount: 0,
    tailMessageId: 'm-2',
    lastReadMessageId: 'm-2',
  });
  assert.equal(
    shouldApplyAuthoritativeSession(localAtM3, lateM2Reply, {
      expectedTailMessageId: 'm-2',
    }),
    false,
  );
  // Even within the same millisecond, local already moved off baseline m-2 to m-3 so m-2 is rejected.
  assert.equal(
    shouldApplyAuthoritativeSession(
      { ...localAtM3, updatedAt: 1000 },
      { ...lateM2Reply, updatedAt: 1000 },
      { expectedTailMessageId: 'm-2' },
    ),
    false,
  );
});

test('findKnownSession resolves grouped child sessions outside root browsing so manual markRead syncs hot-pooled children', () => {
  const rootSessions = [row('root-1', { revision: 5, hasUnread: false })];
  const groupedChildRead = row('child-grouped-1', {
    revision: 5,
    hasUnread: false,
    tailMessageId: 'm-2',
    lastReadMessageId: 'm-2',
  });
  const waitingChild = row('child-waiting-1', {
    revision: 5,
    hasUnread: true,
    tailMessageId: 'm-4',
    lastReadMessageId: 'm-3',
  });

  const resolvedGrouped = findKnownSession('child-grouped-1', [
    rootSessions,
    [groupedChildRead],
    [waitingChild],
    null,
  ]);
  assert.equal(resolvedGrouped?.id, 'child-grouped-1');
  assert.equal(resolvedGrouped?.hasUnread, false);
  // Hot-pooled grouped child still holding stale unread m-2 accepts the same-revision manual read.
  assert.equal(
    isKnownSessionNewerRead(
      { revision: 5, hasUnread: true, tailMessageId: 'm-2' },
      resolvedGrouped,
    ),
    true,
  );

  // Scoped fallback also resolves non-grouped waiting children.
  const resolvedWaiting = findKnownSession('child-waiting-1', [
    rootSessions,
    [],
    [waitingChild],
    null,
  ]);
  assert.equal(resolvedWaiting?.id, 'child-waiting-1');
});
