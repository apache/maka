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
import type { AgentWorkItem, AgentWorkMember } from '../app/bridge.ts';
import {
  activeBakaWorkError,
  applyBakaWorkError,
  applyBakaWorkSnapshot,
  canAdoptSession,
  computeWorkItemAvailability,
  enabledAccessibilityActions,
  groupBakaWorkItems,
  indexManagedWorkItems,
  insertWorkMemberReferenceDraft,
  isWorkActionDisabled,
  pickPrimaryWorkMember,
  replaceMemberRoutes,
  showManualBadge,
  sortWorkMembers,
  workItemActions,
  workMemberKey,
  workMemberMenuId,
} from '../app/state/bakaWorkItems.ts';

function member(sessionId: string, overrides: Partial<AgentWorkMember> = {}): AgentWorkMember {
  return {
    rootId: 'host-a',
    sessionId,
    title: 'Chat ' + sessionId,
    adopted: false,
    archived: false,
    working: false,
    waiting: false,
    failed: false,
    preview: null,
    updatedAt: 100,
    ...overrides,
  };
}

function workItem(id: string, overrides: Partial<AgentWorkItem> = {}): AgentWorkItem {
  return {
    id,
    title: 'Task ' + id,
    mode: 'delegated',
    bucket: 'to_review',
    statusOverride: null,
    members: [member(id)],
    openChoices: [],
    mutedNeedsYou: false,
    updatedAt: 100,
    ...overrides,
  };
}

test('groupBakaWorkItems projects the four authoritative buckets in order and hides empty buckets', () => {
  const items: AgentWorkItem[] = [
    workItem('done-old', { bucket: 'accepted', updatedAt: 10 }),
    workItem('review-1', { bucket: 'to_review', updatedAt: 40 }),
    workItem('run-older', { bucket: 'in_progress', updatedAt: 20 }),
    workItem('run-newer', { bucket: 'in_progress', updatedAt: 50 }),
    workItem('done-new', { bucket: 'accepted', updatedAt: 90 }),
  ];

  const grouped = groupBakaWorkItems(items);
  assert.deepEqual(
    grouped.buckets.map((group) => [group.bucket, group.items.map((item) => item.id)]),
    [
      ['in_progress', ['run-newer', 'run-older']],
      ['to_review', ['review-1']],
      ['accepted', ['done-new', 'done-old']],
    ],
  );
  assert.equal(grouped.needsYou, 0);
  assert.equal(grouped.inProgress, 2);
  assert.equal(grouped.toReview, 1);
  assert.equal(grouped.accepted, 2);
  assert.equal(grouped.activeCount, 3);
  assert.equal(grouped.total, 5);
  assert.equal(grouped.leadItem?.id, 'run-newer');

  const onlyAccepted = groupBakaWorkItems([workItem('done', { bucket: 'accepted' })]);
  assert.deepEqual(
    onlyAccepted.buckets.map((group) => group.bucket),
    ['accepted'],
  );
  assert.equal(onlyAccepted.activeCount, 0);
  assert.equal(onlyAccepted.leadItem, undefined);
});

test('1:N member selection prioritizes reachable members, needs-you over in-progress over recency', () => {
  const item = workItem('work_group', {
    bucket: 'needs_you',
    members: [
      member('recent-idle', { rootId: 'host-a', updatedAt: 500 }),
      member('working-new', { rootId: 'host-a', working: true, updatedAt: 400 }),
      member('working-old', { rootId: 'host-a', working: true, updatedAt: 200 }),
      member('failed-old', { rootId: 'host-b', failed: true, updatedAt: 150 }),
      member('waiting-newer', { rootId: 'host-offline', waiting: true, updatedAt: 300 }),
    ],
  });

  assert.equal(pickPrimaryWorkMember(item)?.sessionId, 'waiting-newer');
  assert.equal(
    pickPrimaryWorkMember(item, (entry) => entry.rootId !== 'host-offline')?.sessionId,
    'failed-old',
  );
  assert.equal(
    pickPrimaryWorkMember(item, () => false),
    undefined,
  );
  assert.deepEqual(
    sortWorkMembers(item.members).map((entry) => entry.sessionId),
    ['waiting-newer', 'failed-old', 'working-new', 'working-old', 'recent-idle'],
  );

  const proposed = workItem('work_proposed', {
    bucket: 'needs_you',
    statusOverride: 'proposed',
    members: [],
  });
  assert.equal(pickPrimaryWorkMember(proposed), undefined);
});

test('showManualBadge displays a badge only in direct mode with at least one active member', () => {
  assert.equal(showManualBadge(workItem('d1', { mode: 'delegated' })), false);
  assert.equal(showManualBadge(workItem('d2', { mode: 'direct' })), true);
  assert.equal(
    showManualBadge(workItem('d3', { mode: 'direct', members: [member('s', { archived: true })] })),
    false,
  );
  assert.equal(showManualBadge(workItem('d4', { mode: 'direct', members: [] })), false);
});

test('workItemActions aligns handoff, mute, mark as done, and detach gating with desktop and Host contract', () => {
  const running = workItem('w1', {
    mode: 'delegated',
    bucket: 'in_progress',
    members: [
      member('s1', { rootId: 'host-a', working: true }),
      member('s2', { rootId: 'host-b' }),
    ],
  });
  assert.deepEqual(workItemActions(running), [
    { kind: 'set_mode', id: 'w1', mode: 'direct' },
    { kind: 'detach_item', id: 'w1' },
  ]);
  assert.deepEqual(workItemActions(running, { target: { rootId: 'host-b', sessionId: 's2' } }), [
    { kind: 'set_mode', id: 'w1', mode: 'direct' },
    { kind: 'detach', rootId: 'host-b', sessionId: 's2' },
  ]);
  assert.deepEqual(workItemActions(running, { isOnline: (rootId) => rootId === 'host-a' }), [
    { kind: 'detach_item', id: 'w1' },
  ]);
  assert.equal(
    computeWorkItemAvailability(running, (rootId) => rootId === 'host-a').canHandOff,
    false,
  );
  assert.equal(computeWorkItemAvailability(running, () => true).canHandOff, true);

  const needsYou = workItem('w-needs', {
    mode: 'delegated',
    bucket: 'needs_you',
    mutedNeedsYou: false,
    members: [member('s-need', { waiting: true })],
  });
  assert.deepEqual(workItemActions(needsYou), [
    { kind: 'set_mode', id: 'w-needs', mode: 'direct' },
    { kind: 'mute_needs_you', id: 'w-needs', muted: true },
    { kind: 'detach_item', id: 'w-needs' },
  ]);

  const toReview = workItem('w-review', {
    mode: 'direct',
    bucket: 'to_review',
    mutedNeedsYou: true,
    members: [member('s-review')],
  });
  assert.deepEqual(workItemActions(toReview), [
    { kind: 'set_mode', id: 'w-review', mode: 'delegated' },
    { kind: 'mute_needs_you', id: 'w-review', muted: false },
    { kind: 'accept', id: 'w-review', disabled: false },
    { kind: 'detach_item', id: 'w-review' },
  ]);

  const archivedAccepted = workItem('w-archived', {
    mode: 'direct',
    bucket: 'accepted',
    members: [member('s-arch', { archived: true })],
  });
  assert.deepEqual(workItemActions(archivedAccepted), []);

  const proposed = workItem('w3', {
    mode: 'delegated',
    bucket: 'needs_you',
    statusOverride: 'proposed',
    members: [],
  });
  assert.deepEqual(workItemActions(proposed), [{ kind: 'mute_needs_you', id: 'w3', muted: true }]);
});

test('insertWorkMemberReferenceDraft preserves cross-host rootId and distinguishes same sessionId across hosts', () => {
  const local = insertWorkMemberReferenceDraft(
    '',
    { id: 'shared-id', title: 'Local task', rootId: 'host-a' },
    'host-a',
  );
  assert.deepEqual(local, {
    next: '[@Local task](maka://session/shared-id) ',
    inserted: true,
  });

  const duplicateLocal = insertWorkMemberReferenceDraft(
    local.next,
    { id: 'shared-id', title: 'Local task', rootId: 'host-a' },
    'host-a',
  );
  assert.deepEqual(duplicateLocal, { next: local.next, inserted: false });

  const crossHostSameId = insertWorkMemberReferenceDraft(
    local.next,
    { id: 'shared-id', title: 'Remote task', rootId: 'host-b', rootName: 'Mac Studio' },
    'host-a',
  );
  assert.deepEqual(crossHostSameId, {
    next: '[@Local task](maka://session/shared-id) [@Remote task (Mac Studio)](maka://root/host-b/session/shared-id) ',
    inserted: true,
  });

  const duplicateCrossHost = insertWorkMemberReferenceDraft(
    crossHostSameId.next,
    { id: 'shared-id', title: 'Remote task', rootId: 'host-b', rootName: 'Mac Studio' },
    'host-a',
  );
  assert.deepEqual(duplicateCrossHost, { next: crossHostSameId.next, inserted: false });
});

test('workMemberMenuId produces stable unique keys independent of member ordering', () => {
  const a = workMemberMenuId('host:a', 'session:1');
  const b = workMemberMenuId('host:b', 'session:1');
  const c = workMemberMenuId('host:a', 'session:2');
  assert.notEqual(a, b);
  assert.notEqual(a, c);
  assert.equal(a, workMemberMenuId('host:a', 'session:1'));
});

test('disabled actions are omitted from accessibilityActions and blocked at dispatch', () => {
  const actions = [
    { id: 'take-over', label: 'Take over' },
    { id: 'done', label: 'Mark as done', disabled: true },
    { id: 'detach', label: 'Move to Chats', disabled: false },
  ];
  assert.deepEqual(enabledAccessibilityActions(actions), [
    { name: 'take-over', label: 'Take over' },
    { name: 'detach', label: 'Move to Chats' },
  ]);
  assert.equal(isWorkActionDisabled({ kind: 'accept', id: 'w1', disabled: true }), true);
  assert.equal(isWorkActionDisabled({ kind: 'accept', id: 'w1', disabled: false }), false);
  assert.equal(isWorkActionDisabled({ kind: 'mute_needs_you', id: 'w1', muted: true }), false);
});

test('watch error recovery clears the error once the re-subscribed watch delivers a fresh snapshot', () => {
  const initial = { sessionId: 'baka-1', items: [workItem('w1')] };
  const recovered = {
    sessionId: 'baka-1',
    items: [workItem('w1', { bucket: 'in_progress', updatedAt: 200 })],
  };

  const afterWatchFail = applyBakaWorkError(undefined, 1, 'watch ended', 'watch');
  assert.equal(activeBakaWorkError(afterWatchFail), 'watch ended');

  const afterQuerySuccess = applyBakaWorkSnapshot(afterWatchFail, 1, initial, 'query');
  assert.deepEqual(afterQuerySuccess.snapshot, initial);
  assert.equal(activeBakaWorkError(afterQuerySuccess), 'watch ended');

  const afterWatchRecover = applyBakaWorkSnapshot(afterQuerySuccess, 1, recovered, 'watch');
  assert.deepEqual(afterWatchRecover.snapshot, recovered);
  assert.equal(activeBakaWorkError(afterWatchRecover), null);

  const nextGeneration = applyBakaWorkSnapshot(afterWatchFail, 2, initial, 'query');
  assert.equal(activeBakaWorkError(nextGeneration), null);
});

test('replaceMemberRoutes switches cleanly across side-question members without stacking main routes', () => {
  type Item = { key: string };
  type Route =
    | { name: 'baka' }
    | { name: 'list' }
    | { name: 'chat'; item: Item; main?: Item; syntheticMain?: boolean };
  const make = (item: Item, opts?: { main?: Item; syntheticMain?: boolean }): Route => ({
    name: 'chat',
    item,
    ...(opts?.main ? { main: opts.main } : {}),
    ...(opts?.syntheticMain ? { syntheticMain: true } : {}),
  });
  const A: Item = { key: 'A' };
  const M: Item = { key: 'M' };
  const M2: Item = { key: 'M2' };
  const S1: Item = { key: 'S1' };
  const S2: Item = { key: 'S2' };

  const toSide = replaceMemberRoutes<Route, Item>([{ name: 'baka' }, make(A)], S1, M, make);
  assert.deepEqual(toSide, [
    { name: 'baka' },
    { name: 'chat', item: M, syntheticMain: true },
    { name: 'chat', item: S1, main: M },
  ]);

  const backToOrdinary = replaceMemberRoutes(toSide, A, undefined, make);
  assert.deepEqual(backToOrdinary, [{ name: 'baka' }, { name: 'chat', item: A }]);

  const backToSide = replaceMemberRoutes(backToOrdinary, S1, M, make);
  assert.deepEqual(backToSide, toSide);

  const toOtherSide = replaceMemberRoutes(backToSide, S2, M2, make);
  assert.deepEqual(toOtherSide, [
    { name: 'baka' },
    { name: 'chat', item: M2, syntheticMain: true },
    { name: 'chat', item: S2, main: M2 },
  ]);

  const manualMain: Route[] = [{ name: 'list' }, make(M), make(S1, { main: M })];
  const sameMainSwitch = replaceMemberRoutes(manualMain, S2, M, make);
  assert.deepEqual(sameMainSwitch, [
    { name: 'list' },
    { name: 'chat', item: M },
    { name: 'chat', item: S2, main: M },
  ]);
});

test('indexManagedWorkItems builds an O(1) lookup with precomputed availability and local manager precedence', () => {
  const items = [
    workItem('work_1', {
      mode: 'direct',
      bucket: 'to_review',
      members: [
        member('s-a', { rootId: 'host-a', adopted: true, working: true }),
        member('s-b', { rootId: 'host-b' }),
      ],
    }),
  ];

  const localOverride = [
    workItem('work_local', {
      members: [member('s-b', { rootId: 'host-b' })],
    }),
  ];
  const crossIndex = indexManagedWorkItems(
    [
      { managerRootId: 'host-a', items },
      { managerRootId: 'host-b', items: [] },
    ],
    (rootId) => rootId === 'host-a',
  );
  const crossMatch = crossIndex.get(workMemberKey('host-b', 's-b'));
  assert.equal(crossMatch?.managerRootId, 'host-a');
  assert.equal(crossMatch?.item.id, 'work_1');
  assert.deepEqual(crossMatch?.availability, {
    hasActiveMember: true,
    canHandOff: false,
    hasWorkingMember: true,
  });
  assert.equal(showManualBadge(crossMatch!.item, crossMatch!.availability.hasActiveMember), true);
  assert.deepEqual(
    workItemActions(crossMatch!.item, {
      target: { rootId: 'host-b', sessionId: 's-b' },
      availability: crossMatch!.availability,
    }),
    [
      { kind: 'accept', id: 'work_1', disabled: true },
      { kind: 'detach', rootId: 'host-b', sessionId: 's-b' },
    ],
  );
  assert.equal(crossIndex.get(workMemberKey('host-a', 's-b')), undefined);

  const localPreferredIndex = indexManagedWorkItems([
    { managerRootId: 'host-a', items },
    { managerRootId: 'host-b', items: localOverride },
  ]);
  const localMatch = localPreferredIndex.get(workMemberKey('host-b', 's-b'));
  assert.equal(localMatch?.managerRootId, 'host-b');
  assert.equal(localMatch?.item.id, 'work_local');

  const base = {
    session: { kind: 'agent' as const, archived: false },
    isBaka: false,
    hasBaka: true,
    managed: false,
    online: true,
  };
  assert.equal(canAdoptSession(base), true);
  assert.equal(canAdoptSession({ ...base, managed: true }), false);
  assert.equal(canAdoptSession({ ...base, isBaka: true }), false);
  assert.equal(canAdoptSession({ ...base, hasBaka: false }), false);
  assert.equal(canAdoptSession({ ...base, online: false }), false);
  assert.equal(canAdoptSession({ ...base, session: { kind: 'room', archived: false } }), false);
  assert.equal(canAdoptSession({ ...base, session: { kind: 'agent', archived: true } }), false);
});
