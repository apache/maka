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
  combineHistoryChunks,
  commitRoomOlderPage,
  commitRoomTail,
  computeRoomPrefixAnchors,
  LivePreviewAccumulator,
  mergeHistoryChunks,
  mergeRawRoomWindow,
  mergeRoomWindow,
  reconcileRoomTail,
  refreshRoomStaleAnchors,
  visibleRoomItems,
} from '../src/lib/preview.ts';

test('LivePreviewAccumulator splices multibyte UTF-8 offsets and tool previews cleanly', () => {
  const acc = new LivePreviewAccumulator();
  const part1 = '你好，';
  const part2 = '世界！';
  const bytes1 = new TextEncoder().encode(part1).byteLength;
  const total = bytes1 + new TextEncoder().encode(part2).byteLength;

  let snap = acc.apply({
    kind: 'cut',
    hostEpoch: 'ep-1',
    runId: 'run-1',
    turnId: 'turn-1',
    stepId: 'step-1',
    attemptId: 'att-1',
    revision: 1,
    dependsOn: 0,
    first: true,
    last: false,
    parts: [
      {
        messageId: 'm-1',
        ordinal: 0,
        startedAt: 1,
        field: { kind: 'text', textKind: 'thinking' },
        offset: 0,
        totalBytes: 8,
        text: 'Checking',
      },
      {
        messageId: 'm-2',
        ordinal: 1,
        startedAt: 2,
        field: { kind: 'tool_input', toolUseId: 'tu-1', name: 'Read', providerExecuted: false },
        offset: 0,
        totalBytes: 16,
        text: '{"path":"a.rs"}',
      },
      {
        messageId: 'm-3',
        ordinal: 2,
        startedAt: 3,
        field: { kind: 'text', textKind: 'body' },
        offset: 0,
        totalBytes: bytes1,
        text: part1,
      },
    ],
  });

  assert.equal(snap.thinking, 'Checking');
  assert.equal(snap.body, '你好，');
  assert.equal(snap.tools.length, 1);
  assert.equal(snap.tools[0].name, 'Read');

  snap = acc.apply({
    kind: 'cut',
    hostEpoch: 'ep-1',
    runId: 'run-1',
    turnId: 'turn-1',
    stepId: 'step-1',
    attemptId: 'att-1',
    revision: 2,
    dependsOn: 1,
    first: false,
    last: true,
    parts: [
      {
        messageId: 'm-3',
        ordinal: 2,
        startedAt: 3,
        field: { kind: 'text', textKind: 'body' },
        offset: bytes1,
        totalBytes: total,
        text: part2,
      },
    ],
  });
  assert.equal(snap.body, '你好，世界！');

  snap = acc.apply({ kind: 'empty', hostEpoch: 'ep-1' });
  assert.equal(snap.awaitingHistoryHandoff, true);
  assert.equal(snap.body, '你好，世界！');

  snap = acc.clearHandoff();
  assert.equal(snap.body, '');
  assert.equal(snap.awaitingHistoryHandoff, false);

  // Stale replay at or below the handoff revision must not resurrect cleared preview.
  snap = acc.apply({
    kind: 'cut',
    hostEpoch: 'ep-1',
    runId: 'run-1',
    turnId: 'turn-1',
    stepId: 'step-1',
    attemptId: 'att-1',
    revision: 2,
    dependsOn: 1,
    first: false,
    last: true,
    parts: [
      {
        messageId: 'm-3',
        ordinal: 2,
        startedAt: 3,
        field: { kind: 'text', textKind: 'body' },
        offset: 0,
        totalBytes: 3,
        text: 'old',
      },
    ],
  });
  assert.equal(snap.body, '');
});

test('LivePreviewAccumulator never emits NUL bytes for partial totalBytes or mid-stream offset > 0', () => {
  const acc = new LivePreviewAccumulator();
  const snap1 = acc.apply({
    kind: 'cut',
    hostEpoch: 'ep-1',
    runId: 'run-2',
    turnId: 'turn-2',
    stepId: 'step-1',
    attemptId: 'att-1',
    revision: 1,
    dependsOn: 0,
    first: true,
    last: false,
    parts: [
      {
        messageId: 'm-1',
        ordinal: 0,
        startedAt: 1,
        field: { kind: 'text', textKind: 'body' },
        offset: 0,
        totalBytes: 6,
        text: '你',
      },
    ],
  });
  assert.equal(snap1.body, '你');
  assert.equal(snap1.body.includes('\u0000'), false);

  const accMid = new LivePreviewAccumulator();
  const snapMid = accMid.apply({
    kind: 'cut',
    hostEpoch: 'ep-1',
    runId: 'run-3',
    turnId: 'turn-3',
    stepId: 'step-1',
    attemptId: 'att-1',
    revision: 5,
    dependsOn: 4,
    first: false,
    last: true,
    parts: [
      {
        messageId: 'm-9',
        ordinal: 0,
        startedAt: 1,
        field: { kind: 'text', textKind: 'body' },
        offset: 12,
        totalBytes: 18,
        text: 'tail',
      },
    ],
  });
  assert.equal(snapMid.body, 'tail');
  assert.equal(snapMid.body.includes('\u0000'), false);
});

test('mergeHistoryChunks preserves mid-turn steer order, separates assistant steps, and merges chunked failures', () => {
  const entries = mergeHistoryChunks([
    {
      role: 'assistant',
      field: 'body',
      turnId: 't-1',
      runId: 'r-1',
      messageId: 'm-a1',
      offset: 0,
      text: 'Step one.',
      order: { path: [1], itemIndex: 0 },
    },
    {
      role: 'assistant',
      field: 'body',
      turnId: 't-1',
      runId: 'r-1',
      messageId: 'm-a2',
      offset: 0,
      text: 'Step two.',
      order: { path: [2], itemIndex: 0 },
    },
    {
      role: 'user',
      field: 'body',
      turnId: 't-1',
      runId: 'r-1',
      messageId: 'm-steer',
      offset: 0,
      text: 'Actually do X',
      order: { path: [3], itemIndex: 0 },
    },
    {
      role: 'assistant',
      field: 'body',
      turnId: 't-1',
      runId: 'r-1',
      messageId: 'm-b',
      offset: 0,
      text: 'Doing X.',
      order: { path: [4], itemIndex: 0 },
    },
    {
      role: 'failure',
      field: 'body',
      turnId: 't-2',
      messageId: 'm-err',
      offset: 0,
      text: 'Part 1 ',
      order: { path: [5], itemIndex: 0 },
    },
    {
      role: 'failure',
      field: 'body',
      turnId: 't-2',
      messageId: 'm-err',
      offset: 7,
      text: 'Part 2',
      order: { path: [5], itemIndex: 0 },
    },
  ]);

  assert.equal(entries.length, 4);
  assert.equal(entries[0].role, 'assistant');
  assert.equal(entries[0].body, 'Step one.\n\nStep two.');
  assert.equal(entries[1].role, 'user');
  assert.equal(entries[1].body, 'Actually do X');
  assert.equal(entries[2].role, 'assistant');
  assert.equal(entries[2].body, 'Doing X.');
  assert.equal(entries[3].role, 'failure');
  assert.equal(entries[3].body, 'Part 1 Part 2');
});

test('combineHistoryChunks retains middle chunks and deduplicates overlaps when tail window slides', () => {
  const mk = (seq, text) => ({
    role: 'assistant',
    field: 'body',
    turnId: `t-${seq}`,
    messageId: `m-${seq}`,
    offset: 0,
    text,
    order: { path: [seq], itemIndex: 0 },
  });
  const older = [mk(1, 'one'), mk(2, 'two')];
  const prevTail = [mk(3, 'three'), mk(4, 'four')];
  const nextTail = [mk(4, 'four'), mk(5, 'five')];
  const keptOlder = combineHistoryChunks(older, prevTail);
  const combined = combineHistoryChunks(keptOlder, nextTail);
  assert.deepEqual(
    combined.map((c) => c.text),
    ['one', 'two', 'three', 'four', 'five'],
  );
});

test('mergeRoomWindow retains middle messages when tail advances and applies deletions', () => {
  const mk = (n, deletedAt = null) => ({ id: 'm-' + n, text: 'msg ' + n, deletedAt });
  const loaded = mergeRoomWindow([mk(47), mk(48)], [mk(49), mk(50), mk(51), mk(52)], true);
  const afterNew = mergeRoomWindow(loaded, [mk(50, 12345), mk(51), mk(52), mk(53)], true);
  assert.deepEqual(
    afterNew.map((m) => m.id),
    ['m-47', 'm-48', 'm-49', 'm-51', 'm-52', 'm-53'],
  );
});

test('Room raw window preserves 1:1 DB page alignment across tombstones, handles >8-page gaps cleanly, and tracks dirty generations', async () => {
  const mk = (seq, deletedAt = null) => ({
    id: 'm-' + seq,
    sequence: seq,
    text: 'msg ' + seq,
    deletedAt,
  });
  const all = Array.from({ length: 529 }, (_, i) => mk(i + 1));

  // 1. Delete #20 FIRST, then #97 arrives (tail = 50..97): raw prefix still has 49 rows (including #20 tombstone),
  // so anchors MUST include BOTH m-1 AND m-49; then deleting #49 separately removes #49 cleanly!
  all[19].deletedAt = 9000;
  let raw = mergeRawRoomWindow(all.slice(0, 48), all.slice(48, 96), true);
  const step1 = await reconcileRoomTail(raw, all.slice(49, 97), true, async () => {
    throw new Error('no gap fetch expected');
  });
  assert.equal(step1.resetToTail, false);
  raw = step1.raw;
  const anchors = computeRoomPrefixAnchors(raw, all.slice(49, 97), 48);
  assert.deepEqual(
    anchors,
    ['m-1', 'm-49'],
    'tombstone #20 must not shift anchor #49 out of coverage',
  );

  // Now delete #49 separately and refresh anchors with concurrency=2.
  all[48].deletedAt = 9999;
  let inFlight = 0;
  let maxInFlight = 0;
  const res1 = await refreshRoomStaleAnchors(
    anchors.map((anchor) => ({ anchor, gen: 1 })),
    async (anchorId) => {
      inFlight += 1;
      maxInFlight = Math.max(maxInFlight, inFlight);
      await new Promise((r) => setTimeout(r, 5));
      inFlight -= 1;
      const start = all.findIndex((m) => m.id === anchorId);
      return all.slice(start, start + 48);
    },
    (page) => {
      raw = mergeRawRoomWindow(raw, page, true);
    },
    2,
  );
  assert.deepEqual(res1.failed, []);
  assert.ok(maxInFlight <= 2);
  const vis = visibleRoomItems(raw);
  assert.equal(vis[0]?.id, 'm-1');
  assert.equal(
    vis.some((m) => m.id === 'm-20'),
    false,
    '#20 must stay deleted',
  );
  assert.equal(
    vis.some((m) => m.id === 'm-49'),
    false,
    'slid-off #49 deleted after #20 must disappear',
  );
  assert.equal(vis.at(-1)?.id, 'm-97');

  // 2. Moderate burst 96 -> 145 (tail 98..145) fills gap #97 continuously.
  const fetchBefore = async (beforeId) => {
    const end = all.findIndex((m) => m.id === beforeId);
    const start = Math.max(0, end - 48);
    const slice = all.slice(start, end);
    return { items: slice, before: start > 0 ? slice[0].id : null };
  };
  const beforeBurst = mergeRawRoomWindow(all.slice(0, 48), all.slice(48, 96), true);
  const afterModerate = await reconcileRoomTail(beforeBurst, all.slice(97, 145), true, fetchBefore);
  assert.equal(afterModerate.resetToTail, false);
  assert.equal(
    afterModerate.raw.some((m) => m.id === 'm-97'),
    true,
    'gap #97 must be bridged',
  );

  // 3. Large suspended-tab jump 96 -> 529 (tail 482..529, >8 gap pages): MUST resetToTail cleanly
  // rather than stitching a discontinuous 95, 96, 98, 99 list!
  const afterHuge = await reconcileRoomTail(beforeBurst, all.slice(481, 529), true, fetchBefore, 8);
  assert.equal(afterHuge.resetToTail, true);
  assert.equal(afterHuge.raw[0]?.id, 'm-482');
  assert.equal(afterHuge.raw.at(-1)?.id, 'm-529');

  // 4. Generation tracking prevents a stale completion from clearing a newer dirty invalidation.
  const dirty = new Map([
    ['m-1', 1],
    ['m-49', 1],
  ]);
  const resGen = await refreshRoomStaleAnchors(
    [
      { anchor: 'm-1', gen: 1 },
      { anchor: 'm-49', gen: 1 },
    ],
    async (anchorId) => {
      if (anchorId === 'm-1') {
        // Simulate a newer room revision arriving while m-1 fetch is in flight!
        dirty.set('m-1', 2);
      }
      if (anchorId === 'm-49') throw new Error('gateway_unavailable');
      return [mk(1)];
    },
    () => {},
    2,
  );
  for (const job of resGen.succeeded) {
    if (dirty.get(job.anchor) === job.gen) dirty.delete(job.anchor);
  }
  assert.equal(
    dirty.get('m-1'),
    2,
    'newer invalidation gen=2 must NOT be cleared by gen=1 response',
  );
  assert.equal(dirty.get('m-49'), 1, 'failed anchor must remain dirty');

  // 5. Delayed response for 1..48 arriving AFTER a 96 -> 529 resetToTail (windowEpoch bump)
  // MUST be discarded before merge so the window stays strictly 482..529.
  let windowEpoch = 1;
  let activeWindow = mergeRawRoomWindow(all.slice(0, 48), all.slice(48, 96), true);
  const epochDirty = new Map([['m-1', 1]]);
  let releaseDelayedFetch;
  const delayedFetchStarted = new Promise((resolve) => {
    releaseDelayedFetch = resolve;
  });
  let resolveFetchBody;
  const capturedEpoch = windowEpoch;
  const inFlightRefresh = refreshRoomStaleAnchors(
    [{ anchor: 'm-1', gen: 1 }],
    async () => {
      releaseDelayedFetch();
      await new Promise((resolve) => {
        resolveFetchBody = resolve;
      });
      return all.slice(0, 48);
    },
    (page, job) => {
      if (windowEpoch !== capturedEpoch) return;
      if (epochDirty.get(job.anchor) !== job.gen) return;
      activeWindow = mergeRawRoomWindow(activeWindow, page, true);
    },
    2,
  );
  await delayedFetchStarted;
  // While 1..48 is in flight, a huge burst 96 -> 529 resets the window to 482..529.
  const resetAfterBurst = await reconcileRoomTail(
    activeWindow,
    all.slice(481, 529),
    true,
    fetchBefore,
    8,
  );
  assert.equal(resetAfterBurst.resetToTail, true);
  activeWindow = resetAfterBurst.raw;
  windowEpoch += 1;
  epochDirty.clear();
  // Release delayed 1..48 response after reset.
  resolveFetchBody();
  await inFlightRefresh;
  const afterDelayed = visibleRoomItems(activeWindow);
  assert.equal(afterDelayed.length, 48, 'late 1..48 response must not append after reset');
  assert.equal(afterDelayed[0]?.id, 'm-482');
  assert.equal(afterDelayed.at(-1)?.id, 'm-529');
  assert.equal(epochDirty.size, 0);

  // 6. First manual older-page load (1..48 before m-49) racing with normal tail slide (50..97):
  // MUST retain boundary #49 while older fetch is in flight so final window is contiguous 1..97
  // with beforeId = null (never 47, 48, 50, 51).
  let winA = {
    raw: all.slice(48, 96),
    beforeId: 'm-49',
    hasOlder: false,
    windowEpoch: 1,
  };
  const loadingOlderA = true;
  const capturedEpochA = winA.windowEpoch;
  // #97 arrives while 1..48 is still in flight; preserveOlder is true because loadingOlderA is true.
  const recA = await reconcileRoomTail(
    winA.raw,
    all.slice(49, 97),
    winA.hasOlder || loadingOlderA,
    fetchBefore,
  );
  winA = commitRoomTail(winA, recA, 'm-50', loadingOlderA);
  assert.equal(winA.raw[0]?.id, 'm-49', 'boundary #49 must survive in-flight older load');
  assert.equal(winA.beforeId, 'm-49');
  // Now 1..48 arrives.
  const olderCommitA = commitRoomOlderPage(winA, capturedEpochA, all.slice(0, 48), null);
  assert.equal(olderCommitA.applied, true);
  winA = olderCommitA.next;
  assert.deepEqual(
    winA.raw.map((m) => m.id),
    all.slice(0, 97).map((m) => m.id),
    'final window must be strictly contiguous 1..97 without dropping #49',
  );
  assert.equal(winA.beforeId, null);

  // 7. Reverse interleaving: window has 49..144 (before m-49), tail jumps to 146..193 and starts
  // async gap-fill for #145; BEFORE gap-fill resolves, manual older load commits 1..48 (before=null).
  // When gap-fill finishes, commitRoomTail MUST merge onto the LATEST window so 1..48 stays intact
  // and final window is strictly contiguous 1..193 with beforeId = null.
  let winB = {
    raw: all.slice(48, 144),
    beforeId: 'm-49',
    hasOlder: true,
    windowEpoch: 1,
  };
  let releaseGapFetch;
  const gapFetchStarted = new Promise((resolve) => {
    releaseGapFetch = resolve;
  });
  let resolveGapFetch;
  const gapPromise = reconcileRoomTail(
    winB.raw,
    all.slice(145, 193),
    winB.hasOlder,
    async (beforeId) => {
      releaseGapFetch();
      await new Promise((resolve) => {
        resolveGapFetch = resolve;
      });
      return fetchBefore(beforeId);
    },
  );
  await gapFetchStarted;
  // Manual older page 1..48 commits BEFORE gap-fill returns!
  const olderCommitB = commitRoomOlderPage(winB, winB.windowEpoch, all.slice(0, 48), null);
  assert.equal(olderCommitB.applied, true);
  winB = olderCommitB.next;
  assert.equal(winB.raw[0]?.id, 'm-1');
  assert.equal(winB.beforeId, null);
  // Release gap-fill (#145 + tail 146..193) and commit onto LATEST winB.
  resolveGapFetch();
  const recB = await gapPromise;
  assert.equal(recB.resetToTail, false);
  winB = commitRoomTail(winB, recB, 'm-146', false);
  assert.deepEqual(
    winB.raw.map((m) => m.id),
    all.slice(0, 193).map((m) => m.id),
    'late gap-fill must merge onto latest window without wiping 1..48',
  );
  assert.equal(winB.beforeId, null);
});
