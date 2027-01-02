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
  INITIAL_UNREAD_PLACING,
  cancelPlacingVisit,
  clearReadVisitState,
  compactScrollEndState,
  compactScrollIntentCancelsPlacing,
  createRowHeightTracker,
  dayMarks,
  endReadVisitState,
  isKnownSessionNewerRead,
  planReadVisitCapture,
  resolveRoomVisit,
  rowsLaidOut,
  rowsPastViewport,
  stepUnreadPlacing,
  stopPlacingVisit,
  turnHeads,
  unreadAfter,
  unreadPlacement,
  unreadReplyTurn,
} from '../app/timelineMarksCore.ts';

const day = (d, h = 9) => new Date(2026, 11, d, h).getTime();
// Entries: { key, turn, at?, rows?, own?, reply? }
const access = {
  key: (e) => e.key,
  turn: (e) => e.turn ?? null,
  time: (e) => e.at,
  rows: (e) => e.rows ?? [],
  skip: (e) => e.own === true || e.key === 'working',
};

test('turnHeads takes the first time of each Turn and reports missing times', () => {
  const { heads, complete } = turnHeads(
    [
      { key: 'a', turn: 't1' },
      { key: 'b', turn: 't1', at: day(8) },
      { key: 'c', turn: 't2' },
    ],
    access,
  );
  assert.deepEqual(heads, [
    { key: 'a', turn: 't1', at: day(8) },
    { key: 'c', turn: 't2' },
  ]);
  assert.equal(complete, false);
});

const head = (key, at, turn = key) => ({ key, turn, at });

test('dayMarks marks day changes across sections and the first head only at the start', () => {
  const sections = [[head('a', day(7))], [head('b', day(7, 20)), head('c', day(8))]];
  assert.deepEqual([...dayMarks(sections, false).keys()], ['c']);
  assert.deepEqual(
    [...dayMarks(sections, true)],
    [
      ['a', day(7)],
      ['c', day(8)],
    ],
  );
});

test('dayMarks keeps later marks when older history is prepended', () => {
  const later = [[head('b', day(8))], [head('c', day(9))]];
  const before = dayMarks(later, false);
  const after = dayMarks([[head('a', day(7))], ...later], false);
  assert.ok(before.has('c') && after.has('c'));
  assert.ok(after.has('b'));
});

test('dayMarks: an untimed head is ignored and a split Turn keeps its first head', () => {
  const marks = dayMarks(
    [
      [head('a', day(8)), head('b')],
      [head('a2', day(9), 'a'), head('c', day(8, 12))],
    ],
    true,
  );
  assert.deepEqual([...marks.keys()], ['a']);
});

test('unreadAfter skips the user prompt and placeholders after the read row', () => {
  const sections = [
    [{ key: 'r1', turn: 't1', rows: ['m1'] }],
    [
      { key: 'p2', turn: 't2', rows: ['m2'], own: true },
      { key: 'working', turn: null },
      { key: 'r2', turn: 't2', rows: ['m3'] },
    ],
  ];
  assert.equal(unreadAfter(sections, access, { kind: 'after', rowId: 'm1' }, false), 'r2');
  assert.equal(unreadAfter(sections, access, { kind: 'after', rowId: 'm3' }, false), undefined);
  assert.equal(unreadAfter(sections, access, { kind: 'after', rowId: 'gone' }, false), undefined);
});

test('unreadAfter falls back to the read Turn when its row is not shown', () => {
  const sections = [
    [
      { key: 'r1', turn: 't1', rows: ['x'] },
      { key: 'r2', turn: 't2' },
    ],
  ];
  assert.equal(
    unreadAfter(sections, access, { kind: 'after', rowId: 'hidden', turn: 't1' }, false),
    'r2',
  );
});

test('unreadAfter for a never-read conversation needs the start of history', () => {
  const sections = [
    [
      { key: 'p', turn: 't1', own: true },
      { key: 'r', turn: 't1' },
    ],
  ];
  assert.equal(unreadAfter(sections, access, { kind: 'start' }, true), 'r');
  assert.equal(unreadAfter(sections, access, { kind: 'start' }, false), undefined);
});

test('unreadReplyTurn anchors the earliest unread reply Turn below the user prompt', () => {
  const reply = (e) => e.reply ?? null;
  const sections = [
    [{ key: 'b1', turn: 't1', reply: 'read' }],
    [
      { key: 'p2', turn: 't2', own: true },
      { key: 's2', turn: 't2' },
      { key: 'b2', turn: 't2', reply: 'unread' },
    ],
    [{ key: 'b3', turn: 't3', reply: 'unread' }],
  ];
  assert.equal(unreadReplyTurn(sections, access, reply), 's2');
  assert.equal(unreadReplyTurn([sections[0]], access, reply), undefined);
});

const placement = (index, viewport, heights = []) =>
  unreadPlacement({
    index,
    viewport: { index: viewport[0], offset: viewport[1] },
    height: (row) => heights[row],
    inset: 12,
    tolerance: 24,
  });

test('unreadPlacement: a reply showing only its last lines starts above', () => {
  assert.equal(placement(3, [3, 900]), 'above');
  assert.equal(placement(3, [3, 25]), 'above');
});

test('unreadPlacement: the earliest of several unread replies scrolled out starts above', () => {
  assert.equal(placement(1, [3, 0]), 'above');
  assert.equal(placement(1, [2, 40], [100, 100, 100]), 'above');
});

test('unreadPlacement: a start on screen never counts as above', () => {
  assert.equal(placement(3, [1, 60], [0, 100, 300]), 'below');
  assert.equal(placement(0, [0, -154]), 'below');
  // Only spacing within the at-end tolerance is cut off.
  assert.equal(placement(3, [3, 24]), 'top');
  // The row before it is not laid out, so how far down it starts is unknown.
  assert.equal(placement(3, [2, 900]), 'top');
});

test('unreadPlacement tells a landed jump from one the end of the content stopped', () => {
  // The jump leaves the inset, which belongs to the row before.
  assert.equal(placement(3, [2, 88], [0, 0, 100]), 'top');
  assert.equal(placement(3, [2, 50], [0, 0, 100]), 'below');
});

test('unreadPlacement: an entry that left the list does not move the view', () => {
  assert.equal(placement(-1, [0, 100]), 'below');
});

const past = (viewport, heights) =>
  rowsPastViewport({
    count: heights.length,
    viewport,
    height: (index) => heights[index],
    padding: 16,
    tolerance: 1,
  });

test('a first reply that grew to fit is at the top with nothing left to scroll', () => {
  const viewport = { index: 0, offset: -16, height: 332 };
  // Its place alone reads as a landed jump; only the end of the rows tells it all fits.
  assert.equal(placement(0, [0, -16], [300]), 'top');
  assert.equal(past(viewport, [300]), false);
  assert.equal(past(viewport, [900]), true);
});

test('rowsPastViewport: rows beyond the viewport need no layout, rows inside it do', () => {
  assert.equal(past({ index: 0, offset: -16, height: 300 }, [900, undefined, undefined]), true);
  assert.equal(past({ index: 0, offset: -16, height: 300 }, [100, undefined]), undefined);
  // Scrolled to the end, and one row short of it.
  assert.equal(past({ index: 1, offset: 616, height: 300 }, [80, 900]), false);
  assert.equal(past({ index: 1, offset: 616, height: 300 }, [80, 900, 40]), true);
});

test('rowsLaidOut waits for the rows between the viewport and the unread entry', () => {
  const heights = [100, undefined, 300];
  const height = (index) => heights[index];
  assert.equal(rowsLaidOut(0, 2, height), false);
  heights[1] = 40;
  assert.equal(rowsLaidOut(0, 2, height), true);
  assert.equal(rowsLaidOut(2, 2, height), true);
});

test('resolveRoomVisit never moves a reader who was not at the end', () => {
  const messages = [
    { id: 'a', sequence: 1, own: false },
    { id: 'b', sequence: 2, own: true },
    { id: 'c', sequence: 3, own: false },
  ];
  const boundary = { kind: 'message', id: 'a' };
  assert.deepEqual(resolveRoomVisit({ boundary, messages, startLoaded: true, mayPlace: true }), {
    kind: 'place',
    readSeq: 1,
    target: 'c',
  });
  assert.deepEqual(resolveRoomVisit({ boundary, messages, startLoaded: true, mayPlace: false }), {
    kind: 'line',
    readSeq: 1,
  });
  const missing = { kind: 'message', id: 'old' };
  assert.equal(
    resolveRoomVisit({ boundary: missing, messages, startLoaded: false, mayPlace: true }).kind,
    'fetch',
  );
  assert.equal(
    resolveRoomVisit({ boundary: missing, messages, startLoaded: false, mayPlace: false }).kind,
    'none',
  );
  assert.equal(
    resolveRoomVisit({ boundary: { kind: 'start' }, messages, startLoaded: false, mayPlace: true })
      .kind,
    'none',
  );
  assert.equal(
    resolveRoomVisit({ boundary: null, messages, startLoaded: true, mayPlace: true }).kind,
    'none',
  );
});

test('dayMarks respects explicit timeZone across UTC midnight', () => {
  const sections = [
    [head('a', Date.UTC(2026, 11, 11, 23, 58)), head('b', Date.UTC(2026, 11, 12, 0, 1))],
  ];
  assert.deepEqual([...dayMarks(sections, true, 'UTC').keys()], ['a', 'b']);
  assert.deepEqual([...dayMarks(sections, true, 'America/New_York').keys()], ['a']);
});

const stepPlacing = (state, overrides) => {
  const heights = overrides.heights ?? [];
  return stepUnreadPlacing(state, {
    index: overrides.index,
    canOpen: overrides.canOpen ?? true,
    viewport: overrides.viewport,
    count: overrides.count ?? heights.length,
    height: (row) => heights[row],
    inset: 12,
    tolerance: 24,
    padding: 16,
    endTolerance: 1,
  });
};

test('stepUnreadPlacing never leaks pre-jump tail fits into post-jump resume', () => {
  // At the tail before jumping, rowsPastViewport is false, yet the unread reply starts above.
  const jump = stepPlacing(INITIAL_UNREAD_PLACING, {
    index: 3,
    viewport: { index: 3, offset: 616, height: 300 },
    heights: [100, 100, 100, 900],
  });
  assert.equal(jump.kind, 'jump');
  assert.equal(jump.state.jumped, true);
  assert.equal(jump.state.fits, false);

  // If the anchor disappears or the viewport goes unmeasured after jumping, never resume to bottom.
  const unmeasured = stepPlacing(jump.state, {
    index: 3,
    canOpen: false,
    viewport: null,
    heights: [100, 100, 100, 900],
  });
  assert.equal(unmeasured.kind, 'wait');
  assert.equal(unmeasured.state.fits, false);

  const vanished = stepPlacing(jump.state, {
    index: -1,
    canOpen: false,
    viewport: { index: 3, offset: 0, height: 300 },
    heights: [100, 100, 100, 900],
  });
  assert.deepEqual(vanished, { kind: 'done', resumeFollowing: false });
});

test('stepUnreadPlacing ignores post-jump placement below when unread rows still extend past viewport', () => {
  const jumped = { jumped: true, fits: false, previous: null };
  // Row 2 (visible in the 12pt inset) grew taller and pushed row 3 past inset + tolerance,
  // while row 3 still extends far beyond the 300pt viewport.
  const first = stepPlacing(jumped, {
    index: 3,
    canOpen: false,
    viewport: { index: 2, offset: 50, height: 300 },
    heights: [100, 100, 150, 900],
  });
  assert.equal(first.kind, 'wait');
  assert.equal(first.state.fits, false);

  const settled = stepPlacing(first.state, {
    index: 3,
    canOpen: false,
    viewport: { index: 2, offset: 50, height: 300 },
    heights: [100, 100, 150, 900],
  });
  assert.deepEqual(settled, { kind: 'done', resumeFollowing: false });
});

test('stepUnreadPlacing resumes following only when post-jump content genuinely fits', () => {
  const jumped = { jumped: true, fits: false, previous: null };
  const first = stepPlacing(jumped, {
    index: 0,
    canOpen: false,
    viewport: { index: 0, offset: -16, height: 332 },
    heights: [300],
  });
  assert.equal(first.kind, 'wait');
  assert.equal(first.state.fits, true);

  // An early anchor loss or null measurement after a transient fits=true must not resume.
  const vanished = stepPlacing(first.state, {
    index: -1,
    canOpen: false,
    viewport: { index: 0, offset: -16, height: 332 },
    heights: [300],
  });
  assert.deepEqual(vanished, { kind: 'done', resumeFollowing: false });

  const unmeasured = stepPlacing(first.state, {
    index: 0,
    canOpen: false,
    viewport: null,
    heights: [300],
  });
  assert.equal(unmeasured.kind, 'wait');
  assert.equal(unmeasured.state.fits, false);

  // Two agreeing post-jump measurements with past === false resume following.
  const settled = stepPlacing(first.state, {
    index: 0,
    canOpen: false,
    viewport: { index: 0, offset: -16, height: 332 },
    heights: [300],
  });
  assert.deepEqual(settled, { kind: 'done', resumeFollowing: true });
});

test('stepUnreadPlacing exits immediately when anchor is missing or opening is disallowed', () => {
  const missingPreJump = stepPlacing(INITIAL_UNREAD_PLACING, {
    index: -1,
    viewport: { index: 0, offset: 0, height: 300 },
    heights: [100, 100],
  });
  assert.deepEqual(missingPreJump, { kind: 'done', resumeFollowing: false });

  const blockedPreJump = stepPlacing(INITIAL_UNREAD_PLACING, {
    index: 1,
    canOpen: false,
    viewport: { index: 1, offset: 500, height: 300 },
    heights: [100, 900],
  });
  assert.deepEqual(blockedPreJump, { kind: 'done', resumeFollowing: false });
});

test('cancelPlacingVisit and clearReadVisitState exit placing without setting scroll interruption', () => {
  const boundary = { kind: 'after', rowId: 'r-1' };
  const placing = {
    visit: { phase: 'placing', boundary },
    ticket: 3,
    interrupted: false,
    pausedAtUnread: true,
  };

  // Explicit navigation (jumpLatest, navigateTurn, ToC, Recall, chooseReading) cancels placing
  // cleanly, preserves the New line boundary, and clears pausedAtUnread with interrupted false.
  const cancelled = cancelPlacingVisit(placing);
  assert.deepEqual(cancelled, {
    visit: { phase: 'reading', boundary },
    ticket: 3,
    interrupted: false,
    pausedAtUnread: false,
  });
  assert.notEqual(cancelled.visit, placing.visit);

  // Sending (including sendExternalPrompt) clears the visit, bumps the ticket, and preserves
  // pausedAtUnread so the send handler can still resume following when the user never navigated.
  const cleared = clearReadVisitState(placing);
  assert.deepEqual(cleared, {
    visit: { phase: 'reading', boundary: null },
    ticket: 4,
    interrupted: false,
    pausedAtUnread: true,
  });

  // Clearing while capturing invalidates the in-flight capture ticket; away stays away.
  const clearedCapture = clearReadVisitState({
    visit: { phase: 'capturing' },
    ticket: 5,
    interrupted: true,
    pausedAtUnread: false,
  });
  assert.deepEqual(clearedCapture, {
    visit: { phase: 'reading', boundary: null },
    ticket: 6,
    interrupted: false,
    pausedAtUnread: false,
  });
  const clearedAway = clearReadVisitState({
    visit: { phase: 'away' },
    ticket: 6,
    interrupted: true,
    pausedAtUnread: false,
  });
  assert.deepEqual(clearedAway, {
    visit: { phase: 'away' },
    ticket: 6,
    interrupted: false,
    pausedAtUnread: false,
  });

  // User scroll gesture stops placing and marks interrupted=true; blur/hide clears interrupted
  // while preserving pausedAtUnread for the still-mounted conversation.
  const stopped = stopPlacingVisit(placing);
  assert.deepEqual(stopped, {
    visit: { phase: 'reading', boundary },
    ticket: 3,
    interrupted: true,
    pausedAtUnread: true,
  });
  assert.deepEqual(endReadVisitState(stopped), {
    visit: { phase: 'away' },
    ticket: 4,
    interrupted: false,
    pausedAtUnread: true,
  });
});

test('compact scroll helpers clear sticky placingInterrupted on 0-delta end and downward wheel', () => {
  // 0-delta drag or bottom-edge scroll returning to idle clears interrupted.
  assert.deepEqual(compactScrollEndState('dragging', 400, 400, true), {
    scrollInput: 'idle',
    interrupted: false,
  });
  // Pending movement still arriving preserves interrupted until onScroll runs.
  assert.deepEqual(compactScrollEndState('dragging', 350, 400, true), {
    scrollInput: 'pending',
    interrupted: true,
  });
  // Already idle stays idle and cleared.
  assert.deepEqual(compactScrollEndState('idle', 400, 400, true), {
    scrollInput: 'idle',
    interrupted: false,
  });

  // End intent and non-drag downward wheel cancel placing without sticking interrupted.
  assert.equal(compactScrollIntentCancelsPlacing('end', undefined, 'idle'), true);
  assert.equal(compactScrollIntentCancelsPlacing('scroll', 16, 'idle'), true);
  assert.equal(compactScrollIntentCancelsPlacing('scroll', 16, 'dragging'), false);
  assert.equal(compactScrollIntentCancelsPlacing('scroll', -16, 'idle'), false);
  assert.equal(compactScrollIntentCancelsPlacing('scroll', 0, 'idle'), false);
  assert.equal(compactScrollIntentCancelsPlacing('scroll', undefined, 'idle'), false);
  assert.equal(compactScrollIntentCancelsPlacing('start', undefined, 'idle'), false);
});

test('explicit navigation clears pausedAtUnread so a later send keeps the chosen reading position', () => {
  const boundary = { kind: 'after', rowId: 'r-1' };
  const settledAtUnread = {
    visit: { phase: 'reading', boundary },
    ticket: 3,
    interrupted: false,
    pausedAtUnread: true,
  };
  // Jumping to an earlier turn in the loaded tail window clears pausedAtUnread.
  const afterJump = cancelPlacingVisit(settledAtUnread);
  assert.equal(afterJump.pausedAtUnread, false);
  // A subsequent send clears the visit without re-enabling pausedAtUnread.
  const afterSend = clearReadVisitState(afterJump);
  assert.equal(afterSend.pausedAtUnread, false);
  assert.deepEqual(afterSend.visit, { phase: 'reading', boundary: null });
});

test('endReadVisitState preserves pausedAtUnread across blur and refocus so a later send resumes following', () => {
  const boundary = { kind: 'after', rowId: 'r-1' };
  const settledAtUnread = {
    visit: { phase: 'reading', boundary },
    ticket: 3,
    interrupted: true,
    pausedAtUnread: true,
  };
  // Window blur / hide triggers endReadVisit while the conversation stays mounted and paused.
  const blurred = endReadVisitState(settledAtUnread);
  assert.deepEqual(blurred, {
    visit: { phase: 'away' },
    ticket: 4,
    interrupted: false,
    pausedAtUnread: true,
  });
  // Returning to the window and sending without scrolling or jumping still sees pausedAtUnread.
  const refocused = { ...blurred, visit: { phase: 'reading', boundary } };
  const afterSend = clearReadVisitState(refocused);
  assert.equal(afterSend.pausedAtUnread, true);
  assert.deepEqual(afterSend.visit, { phase: 'reading', boundary: null });
});

test('createRowHeightTracker preserves height on same-height cell reuse so short unread settles without burning 20 looks', () => {
  const tracker = createRowHeightTracker();
  const cell0 = tracker.createCell();
  const cell1 = tracker.createCell();
  const cell2 = tracker.createCell();

  cell0.bind('row-0');
  cell0.measure('row-0', 80);
  cell1.bind('row-1');
  cell1.measure('row-1', 80);
  // Live streaming cell lays out at 80pt, then NSH reuses the same cell for the persisted key
  // with identical height (so NSH skips onLayout for the new key).
  cell2.bind('live-2');
  cell2.measure('live-2', 80);
  cell2.unbind('live-2');
  assert.equal(tracker.get('live-2'), undefined);
  assert.equal(cell2.bind('row-2'), 80);
  assert.equal(tracker.get('row-2'), 80);

  // Overlapping swap where cell1 binds key B before cell0 unbinds key B must not wipe key B.
  cell0.unbind('row-0');
  cell0.bind('row-1');
  cell1.unbind('row-1');
  assert.equal(tracker.get('row-1'), 80);
  cell0.measure('row-1', 96);
  assert.equal(tracker.get('row-1'), 96);
  cell1.bind('row-0');
  assert.equal(tracker.get('row-0'), 80);

  const keys = ['row-0', 'row-1', 'row-2'];
  const viewport = { index: 0, offset: -16, height: 600 };
  let state = INITIAL_UNREAD_PLACING;
  let looks = 0;
  for (; looks < 20; looks++) {
    const step = stepUnreadPlacing(state, {
      index: 2,
      canOpen: true,
      viewport,
      count: keys.length,
      height: (row) => tracker.get(keys[row]),
      inset: 12,
      tolerance: 24,
      padding: 16,
      endTolerance: 1,
    });
    if (step.kind === 'done') {
      assert.equal(step.resumeFollowing, false);
      break;
    }
    assert.equal(step.kind, 'wait');
    state = step.state;
  }
  // Settles on look 1 (second agreeing measurement, 1 interval) rather than burning 20 looks.
  assert.equal(looks, 1);
});

test('cross-screen long unread still jumps to New line even after reusing a shorter cell height', () => {
  const tracker = createRowHeightTracker();
  const cell0 = tracker.createCell();
  const cell1 = tracker.createCell();
  cell0.bind('row-0');
  cell0.measure('row-0', 80);
  cell1.bind('prev-short');
  cell1.measure('prev-short', 80);
  cell1.unbind('prev-short');
  // Reused cell initially carries 80pt before NSH lays out the 900pt long reply.
  assert.equal(cell1.bind('long-unread'), 80);

  const keys = ['row-0', 'long-unread'];
  const look0 = stepUnreadPlacing(INITIAL_UNREAD_PLACING, {
    index: 1,
    canOpen: true,
    viewport: { index: 0, offset: -16, height: 300 },
    count: keys.length,
    height: (row) => tracker.get(keys[row]),
    inset: 12,
    tolerance: 24,
    padding: 16,
    endTolerance: 1,
  });
  assert.equal(look0.kind, 'wait');

  // NSH finishes laying out the long reply at 900pt and autoscrolls to the bottom.
  cell1.measure('long-unread', 900);
  const look1 = stepUnreadPlacing(look0.state, {
    index: 1,
    canOpen: true,
    viewport: { index: 1, offset: 616, height: 300 },
    count: keys.length,
    height: (row) => tracker.get(keys[row]),
    inset: 12,
    tolerance: 24,
    padding: 16,
    endTolerance: 1,
  });
  assert.equal(look1.kind, 'jump');
  assert.equal(look1.state.jumped, true);

  // After jumping to the New line at the top of long-unread, two agreeing looks pause at New.
  const postJump1 = stepUnreadPlacing(look1.state, {
    index: 1,
    canOpen: false,
    viewport: { index: 1, offset: -12, height: 300 },
    count: keys.length,
    height: (row) => tracker.get(keys[row]),
    inset: 12,
    tolerance: 24,
    padding: 16,
    endTolerance: 1,
  });
  assert.equal(postJump1.kind, 'wait');
  const postJump2 = stepUnreadPlacing(postJump1.state, {
    index: 1,
    canOpen: false,
    viewport: { index: 1, offset: -12, height: 300 },
    count: keys.length,
    height: (row) => tracker.get(keys[row]),
    inset: 12,
    tolerance: 24,
    padding: 16,
    endTolerance: 1,
  });
  assert.deepEqual(postJump2, { kind: 'done', resumeFollowing: false });
});

test('planReadVisitCapture reuses observed state, skips baka wait only when confirmed ordinary, and keeps former Baka safe', () => {
  // Hot-pooled confirmed ordinary chat already observed: zero observe RPC and no baka wait.
  assert.deepEqual(
    planReadVisitCapture({
      readRevision: 5,
      readHasUnread: true,
      readTailMessageId: 'm-2',
      hasPendingObserve: false,
      knownSession: { revision: 5, hasUnread: true, tailMessageId: 'm-2' },
      bakaIdentity: 'ordinary',
      knownBakaSessionId: 'baka-1',
      sessionId: 'chat-1',
    }),
    { observe: 'reuse', awaitBakaIdentity: false, queryBakaOutbox: false },
  );

  // Cold-open with openTranscript observe in flight and identity still unknown (could be an
  // archived former Baka even when current Baka ID differs): await pending observe and keep
  // awaiting baka.whenIdentified.
  assert.deepEqual(
    planReadVisitCapture({
      readRevision: -1,
      readHasUnread: false,
      readTailMessageId: null,
      hasPendingObserve: true,
      bakaIdentity: 'unknown',
      knownBakaSessionId: 'baka-current',
      sessionId: 'former-baka-archived',
    }),
    { observe: 'await_pending', awaitBakaIdentity: true, queryBakaOutbox: false },
  );

  // Same when knownBakaSessionId is null and identity has not yet resolved.
  assert.deepEqual(
    planReadVisitCapture({
      readRevision: 3,
      readHasUnread: true,
      readTailMessageId: 'm-2',
      hasPendingObserve: false,
      bakaIdentity: 'unknown',
      knownBakaSessionId: null,
      sessionId: 'former-baka-archived',
    }),
    { observe: 'reuse', awaitBakaIdentity: true, queryBakaOutbox: false },
  );

  // Sidebar already observed a newer unread tail at the same revision: fetch fresh state.
  assert.deepEqual(
    planReadVisitCapture({
      readRevision: 5,
      readHasUnread: false,
      readTailMessageId: 'm-1',
      hasPendingObserve: false,
      knownSession: { revision: 5, hasUnread: true, tailMessageId: 'm-2' },
      bakaIdentity: 'ordinary',
      knownBakaSessionId: 'baka-1',
      sessionId: 'chat-1',
    }),
    { observe: 'fetch', awaitBakaIdentity: false, queryBakaOutbox: false },
  );

  // Baka session queries bakaOutbox directly without waiting when knownBakaSessionId matches.
  assert.deepEqual(
    planReadVisitCapture({
      readRevision: 3,
      readHasUnread: false,
      readTailMessageId: 'm-1',
      hasPendingObserve: false,
      bakaIdentity: 'baka',
      knownBakaSessionId: 'baka-1',
      sessionId: 'baka-1',
    }),
    { observe: 'reuse', awaitBakaIdentity: false, queryBakaOutbox: true },
  );
});

test('isKnownSessionNewerRead accepts same-revision manual markRead without accepting uncommitted optimistic clears', () => {
  const hotPoolUnread = { revision: 5, hasUnread: true, tailMessageId: 'm-2' };

  // Manual markRead from sidebar keeps revision=5 and sets lastReadMessageId === tailMessageId.
  assert.equal(
    isKnownSessionNewerRead(hotPoolUnread, {
      revision: 5,
      hasUnread: false,
      tailMessageId: 'm-2',
      lastReadMessageId: 'm-2',
    }),
    true,
  );

  // Uncommitted optimistic clear keeps old lastReadMessageId and must not suppress observe/New.
  assert.equal(
    isKnownSessionNewerRead(hotPoolUnread, {
      revision: 5,
      hasUnread: false,
      tailMessageId: 'm-2',
      lastReadMessageId: 'm-1',
    }),
    false,
  );

  // Cold open (revision < 0) never short-circuits initial observe.
  assert.equal(
    isKnownSessionNewerRead(
      { revision: -1, hasUnread: false, tailMessageId: null },
      { revision: 5, hasUnread: false, tailMessageId: 'm-2', lastReadMessageId: 'm-2' },
    ),
    false,
  );
});
