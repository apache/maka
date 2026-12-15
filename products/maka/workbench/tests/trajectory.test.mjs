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
import { projectProcessGroups } from '../app/processGroups.ts';
import {
  projectTrajectory,
  resolveToolTiming,
  toolRecordedDurationMs,
  trajectoryHitTest,
  trajectoryOverlaps,
  trajectoryRecordKey,
  trajectoryRecordKind,
  trajectoryRequestThroughput,
  trajectorySelectionFromRange,
  trajectorySelectionRange,
  trajectoryTimeline,
  trajectoryTimelineKeysInRange,
  trajectoryTimelineTurnsInRange,
  trajectoryTokenBreakdown,
  trajectoryZoom,
  trajectoryZoomAnchorFromRange,
  trajectoryZoomAnchorRange,
  visibleTrajectory,
} from '../app/trajectory.ts';

function mulberry32(seed) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function generateSession(seed, turnOffset = 0) {
  const rand = mulberry32(seed);
  const turnCount = 1 + Math.floor(rand() * 5);
  const rowsById = new Map();
  const turns = new Map();
  const toolTiming = new Map();
  const requests = [];
  let clock = 1_700_000_000_000 + turnOffset * 600_000;
  let seq = 1 + turnOffset * 50;

  for (let i = 1; i <= turnCount; i++) {
    const t = turnOffset + i;
    if (i > 1 && rand() < 0.6) {
      clock += 60_000 + Math.floor(rand() * 3_600_000);
    }
    const turnKey = `t${t}`;
    const turnStart = clock;
    let itemIndex = 0;

    const uId = `u-${t}`;
    rowsById.set(uId, {
      key: uId,
      role: 'user',
      field: 'body',
      text: `prompt ${t}`,
      turnId: turnKey,
      order: { path: [t], itemIndex: itemIndex++ },
      timestamp: clock,
    });
    clock += 50 + Math.floor(rand() * 300);

    const stepCount = 1 + Math.floor(rand() * 3);
    for (let s = 1; s <= stepCount; s++) {
      const reqStart = clock;
      const ttft = 50 + Math.floor(rand() * 800);
      const gen = 100 + Math.floor(rand() * 2500);
      const reqEnd = reqStart + ttft + gen;
      const finished = rand() < 0.9;
      requests.push({
        turnKey,
        request: {
          order: { path: [t], itemIndex: itemIndex++ },
          stepId: `s-${t}-${s}`,
          attemptId: `a-${t}-${s}`,
          modelId: 'model-a',
          purpose: rand() < 0.15 ? 'summary' : 'main',
          startedAt: reqStart,
          firstTokenAt: finished || rand() < 0.5 ? reqStart + ttft : null,
          estimatedInputTokens: 200 * s,
          finished: finished
            ? {
                at: reqEnd,
                outcome: rand() < 0.12 ? 'error' : 'success',
                usage: { input_tokens: 200 * s, output_tokens: 80 * s },
              }
            : null,
        },
      });
      clock = reqStart + 20;

      if (rand() < 0.5) {
        const thId = `th-${t}-${s}`;
        rowsById.set(thId, {
          key: thId,
          role: 'assistant',
          field: 'thinking',
          text: rand() < 0.25 ? '   ' : `thought ${t}.${s}`,
          turnId: turnKey,
          order: { path: [t], itemIndex: itemIndex++ },
          timestamp: clock,
        });
        clock += 40;
      }

      const toolCount = Math.floor(rand() * 3);
      const activeToolIds = [];
      for (let k = 0; k < toolCount; k++) {
        const toolUseId = `tool-${t}-${s}-${k}`;
        const ancestors =
          activeToolIds.length > 0 && rand() < 0.45
            ? activeToolIds.slice(-Math.min(2, activeToolIds.length))
            : [];
        const toolStart = clock;
        const durationMs = rand() < 0.7 ? 30 + Math.floor(rand() * 900) : undefined;
        const toolEnd = toolStart + (durationMs ?? 50);
        const rowId = `tr-${t}-${s}-${k}`;
        rowsById.set(rowId, {
          key: rowId,
          role: 'tool_result',
          field: 'body',
          text: `run ${toolUseId}`,
          turnId: turnKey,
          order: { path: [t], itemIndex: itemIndex++ },
          timestamp: toolEnd,
          closedAt: seq++,
          tool: {
            toolUseId,
            call: {
              ancestorToolUseIds: ancestors,
              name: ancestors.length > 0 ? 'Read' : 'Shell',
              origin: 'code_mode',
              position: { kind: 'live', sequence: seq++ },
              title: null,
              pending: false,
              dispatched: true,
            },
            result: {
              settlement: 'settled',
              isError: rand() < 0.1,
              details: durationMs !== undefined ? { durationMs } : null,
            },
          },
        });
        toolTiming.set(rowId, { startedAt: toolStart, finishedAt: toolEnd });
        activeToolIds.push(toolUseId);
        clock = toolEnd + 20;
      }

      const aId = `a-${t}-${s}`;
      rowsById.set(aId, {
        key: aId,
        role: 'assistant',
        field: 'body',
        text: `reply ${t}.${s}`,
        turnId: turnKey,
        order: { path: [t], itemIndex: itemIndex++ },
        timestamp: clock,
      });
      clock = Math.max(clock + 10, reqEnd + 10);
    }

    turns.set(turnKey, {
      turnKey,
      openingRowId: uId,
      rowIds: [...rowsById.values()].filter((r) => r.turnId === turnKey).map((r) => r.key),
      active: false,
      outcome: 'completed',
      timing: { startedAt: turnStart, finishedAt: clock },
    });
  }

  return { projection: { rowsById, turns, toolTiming }, requests };
}

test('trajectory projection, visibility, and timeline invariants across randomized sessions', () => {
  for (let seed = 1; seed <= 100; seed++) {
    const { projection, requests } = generateSession(seed);
    const entries = projectTrajectory(projection, requests);

    let lastTurnIndex = 0;
    let lastRequestIndex = 0;
    const seenKeys = new Set();
    for (const entry of entries) {
      assert.ok(!seenKeys.has(entry.key), `duplicate key ${entry.key} (seed ${seed})`);
      seenKeys.add(entry.key);
      if (entry.kind === 'trajectory-turn') {
        assert.equal(entry.turnIndex, lastTurnIndex + 1);
        lastTurnIndex = entry.turnIndex;
      } else if (entry.kind === 'trajectory-request') {
        assert.equal(entry.requestIndex, lastRequestIndex + 1);
        lastRequestIndex = entry.requestIndex;
      } else if (entry.kind === 'trajectory-record') {
        const row = projection.rowsById.get(entry.rowId);
        assert.ok(row);
        assert.ok(!(row.field === 'thinking' && !row.text.trim()));
      }
    }

    const turnEntries = entries.filter((e) => e.kind === 'trajectory-turn');
    for (const turn of turnEntries) {
      const ownedRecords = entries.filter(
        (e) => e.kind === 'trajectory-record' && e.turnKey === turn.turnKey,
      );
      const ownedRequests = entries.filter(
        (e) => e.kind === 'trajectory-request' && e.turnKey === turn.turnKey,
      );
      assert.equal(turn.recordCount, ownedRecords.length);
      assert.equal(turn.requestCount, ownedRequests.length);
    }

    const allCollapsed = visibleTrajectory(
      entries,
      new Set(turnEntries.map((t) => t.turnKey)),
      new Set(),
      null,
    );
    assert.ok(allCollapsed.every((e) => e.kind === 'trajectory-turn' || e.turnKey === null));

    const parentToolKeys = new Set(
      entries.flatMap((e) => (e.kind === 'trajectory-record' ? e.ancestorToolKeys : [])),
    );
    const subcallsCollapsed = visibleTrajectory(entries, new Set(), parentToolKeys, null);
    for (const entry of subcallsCollapsed) {
      if (entry.kind === 'trajectory-record') {
        assert.equal(entry.ancestorToolKeys.length, 0);
      }
    }

    const seq = trajectoryTimeline(entries, projection.rowsById, 'sequence', projection.toolTiming);
    const dur = trajectoryTimeline(entries, projection.rowsById, 'duration', projection.toolTiming);

    for (const tl of [seq, dur]) {
      assert.ok(tl.domain !== null, `seed ${seed} mode ${tl.mode} should have domain`);
      assert.ok(tl.domain.end > tl.domain.start);
      let prevStart = -Infinity;
      for (const span of tl.spans) {
        assert.ok(span.lane === 0 || span.lane === 1 || span.lane === 2);
        assert.ok(span.end >= span.start);
        assert.ok(span.start >= tl.domain.start && span.end <= tl.domain.end);
        assert.ok(span.start >= prevStart);
        prevStart = span.start;
        if (span.firstToken !== undefined) {
          assert.ok(span.firstToken >= span.start && span.firstToken <= span.end);
        }
      }

      assert.equal(trajectoryTimelineKeysInRange(tl, null), null);
      assert.equal(trajectoryTimelineTurnsInRange(tl, null), null);
      const fullKeys = trajectoryTimelineKeysInRange(tl, tl.domain);
      assert.equal(fullKeys.size, tl.spans.length);

      const mid = tl.domain.start + (tl.domain.end - tl.domain.start) / 2;
      const sub = { start: tl.domain.start, end: mid };
      const subKeys = trajectoryTimelineKeysInRange(tl, sub);
      const subTurns = trajectoryTimelineTurnsInRange(tl, sub);
      for (const span of tl.spans) {
        const overlaps = trajectoryOverlaps(sub, span.start, span.end);
        assert.equal(subKeys.has(span.key), overlaps);
        if (overlaps && span.turnKey !== null) {
          assert.ok(subTurns.has(span.turnKey));
        }
      }

      const zoomed = trajectoryZoom(tl.domain, mid, (tl.domain.end - tl.domain.start) / 4);
      assert.ok(zoomed.start >= tl.domain.start && zoomed.end <= tl.domain.end);
      assert.ok(zoomed.end > zoomed.start);
    }

    assert.equal(seq.spans.length, entries.filter((e) => e.kind !== 'trajectory-turn').length);
    for (let i = 0; i < seq.spans.length; i++) {
      assert.equal(seq.spans[i].start, i);
      assert.equal(seq.spans[i].end, i + 1);
    }

    for (const span of dur.spans) {
      if (span.kind === 'tool' || span.kind === 'subtool') {
        const entry = entries.find((e) => e.key === span.key);
        const row = projection.rowsById.get(entry.rowId);
        const expected = resolveToolTiming(row, projection.toolTiming.get(entry.rowId));
        assert.equal(span.durationMs, expected.durationMs);
        assert.equal(
          span.end - span.start,
          (expected.finishedAt ?? expected.startedAt) - expected.startedAt,
        );
      }
    }
  }
});

test('paired tool_call and tool_result place tool span on [start, end] rather than after finish', () => {
  const callPos = { kind: 'live', sequence: 10, fact: 'f1', itemIndex: 0 };
  const resultPos = { kind: 'live', sequence: 12, fact: 'f2', itemIndex: 0 };
  const projected = projectProcessGroups({
    rows: [
      {
        role: 'user',
        field: 'body',
        text: 'run shell',
        turnId: 't1',
        position: { kind: 'live', sequence: 1, fact: 'f0', itemIndex: 0 },
        order: { path: [1], itemIndex: 0 },
        timestamp: 0,
      },
      {
        role: 'tool_call',
        field: 'body',
        text: 'ls',
        turnId: 't1',
        position: callPos,
        order: { path: [1], itemIndex: 1 },
        timestamp: 0,
        tool: {
          toolUseId: 'tu-1',
          call: {
            ancestorToolUseIds: [],
            name: 'Shell',
            origin: 'code_mode',
            position: callPos,
            title: null,
            pending: false,
            dispatched: true,
          },
          result: null,
        },
      },
      {
        role: 'tool_result',
        field: 'body',
        text: 'done',
        turnId: 't1',
        position: resultPos,
        order: { path: [1], itemIndex: 2 },
        timestamp: 10_000,
        tool: {
          toolUseId: 'tu-1',
          call: {
            ancestorToolUseIds: [],
            name: 'Shell',
            origin: 'code_mode',
            position: callPos,
            title: null,
            pending: false,
            dispatched: true,
          },
          result: {
            settlement: 'settled',
            isError: false,
            details: { durationMs: 10_000 },
          },
        },
      },
    ],
    toolActivity: [],
    activeTurnId: null,
  });

  const entries = projectTrajectory(projected, []);
  const dur = trajectoryTimeline(entries, projected.rowsById, 'duration', projected.toolTiming);
  const toolSpan = dur.spans.find((s) => s.kind === 'tool');
  assert.ok(toolSpan);
  assert.equal(toolSpan.start, 0);
  assert.equal(toolSpan.end, 10_000);
  assert.equal(toolSpan.timestamp, 0);
  assert.equal(toolSpan.durationMs, 10_000);

  const unpairedWithDuration = resolveToolTiming({
    role: 'tool_result',
    timestamp: 10_000,
    tool: { result: { details: { durationMs: 4_000 } } },
  });
  assert.deepEqual(unpairedWithDuration, {
    startedAt: 6_000,
    finishedAt: 10_000,
    durationMs: 4_000,
  });

  const unpairedWithoutDuration = resolveToolTiming({
    role: 'tool_result',
    timestamp: 10_000,
    tool: { result: { details: null } },
  });
  assert.deepEqual(unpairedWithoutDuration, {
    startedAt: undefined,
    finishedAt: 10_000,
    durationMs: undefined,
  });

  const progressCallPos = { kind: 'live', sequence: 20, fact: 'f3', itemIndex: 0 };
  const progressPos = { kind: 'live', sequence: 21, fact: 'f4', itemIndex: 0 };
  const inProgress = projectProcessGroups({
    rows: [
      {
        role: 'tool_call',
        field: 'body',
        text: 'build',
        turnId: 't2',
        position: progressCallPos,
        order: { path: [2], itemIndex: 0 },
        timestamp: 1_000,
        tool: {
          toolUseId: 'tu-prog',
          call: {
            ancestorToolUseIds: [],
            name: 'Shell',
            origin: 'code_mode',
            position: progressCallPos,
            title: null,
            pending: false,
            dispatched: true,
          },
          result: null,
        },
      },
      {
        role: 'tool_result',
        field: 'body',
        text: 'compiling…',
        turnId: 't2',
        position: progressPos,
        order: { path: [2], itemIndex: 1 },
        timestamp: 6_000,
        tool: {
          toolUseId: 'tu-prog',
          call: {
            ancestorToolUseIds: [],
            name: 'Shell',
            origin: 'code_mode',
            position: progressCallPos,
            title: null,
            pending: false,
            dispatched: true,
          },
          result: null,
        },
      },
    ],
    toolActivity: [],
    activeTurnId: 't2',
  });
  const progId = [...inProgress.rowsById.keys()][0];
  const progTiming = resolveToolTiming(
    inProgress.rowsById.get(progId),
    inProgress.toolTiming.get(progId),
  );
  assert.deepEqual(progTiming, {
    startedAt: 1_000,
    finishedAt: undefined,
    durationMs: undefined,
  });

  const standaloneProgress = resolveToolTiming({
    role: 'tool_result',
    position: progressPos,
    timestamp: 6_000,
    tool: { result: null },
  });
  assert.deepEqual(standaloneProgress, {
    startedAt: undefined,
    finishedAt: undefined,
    durationMs: undefined,
  });
});

test('duration brush keeps exact brushed bounds without expanding to enclosing request and survives history prepend', () => {
  const rowsById = new Map([
    [
      'r-early',
      {
        key: 'r-early',
        role: 'assistant',
        field: 'thinking',
        text: 'early thought',
        turnId: 't2',
        order: { path: [2], itemIndex: 1 },
        timestamp: 1_000_001_000,
      },
    ],
    [
      'r-late',
      {
        key: 'r-late',
        role: 'assistant',
        field: 'thinking',
        text: 'late thought',
        turnId: 't2',
        order: { path: [2], itemIndex: 2 },
        timestamp: 1_000_008_500,
      },
    ],
  ]);
  const turns = new Map([
    [
      't2',
      {
        turnKey: 't2',
        timing: null,
        active: false,
        finalOutputIds: [],
        answerOutputIds: [],
        finalAnswerStarted: false,
        interleavedInput: false,
        worked: true,
      },
    ],
  ]);
  const requests = [
    {
      turnKey: 't2',
      request: {
        order: { path: [2], itemIndex: 0 },
        stepId: 's1',
        attemptId: 'a1',
        modelId: 'model-a',
        purpose: 'main',
        startedAt: 1_000_000_000,
        firstTokenAt: 1_000_000_500,
        estimatedInputTokens: 100,
        finished: { at: 1_000_010_000, outcome: 'success', usage: null },
      },
    },
  ];
  const entries = projectTrajectory({ rowsById, turns, toolTiming: new Map() }, requests);
  const dur = trajectoryTimeline(entries, rowsById, 'duration');

  const selection = trajectorySelectionFromRange(dur, {
    start: 1_000_008_400,
    end: 1_000_008_600,
  });
  assert.deepEqual(selection, {
    kind: 'time',
    startMs: 1_000_008_400,
    endMs: 1_000_008_600,
  });

  const resolved = trajectorySelectionRange(dur, selection);
  assert.deepEqual(resolved, { start: 1_000_008_400, end: 1_000_008_600 });
  const keys = trajectoryTimelineKeysInRange(dur, resolved);
  assert.equal(keys.has(trajectoryRecordKey('r-late')), true);
  assert.equal(keys.has(trajectoryRecordKey('r-early')), false);

  const olderRows = new Map([
    [
      'r-old',
      {
        key: 'r-old',
        role: 'user',
        field: 'body',
        text: 'older turn',
        turnId: 't1',
        order: { path: [1], itemIndex: 0 },
        timestamp: 999_000_000,
      },
    ],
    ...rowsById,
  ]);
  const olderTurns = new Map([
    [
      't1',
      {
        turnKey: 't1',
        timing: null,
        active: false,
        finalOutputIds: [],
        answerOutputIds: [],
        finalAnswerStarted: false,
        interleavedInput: false,
        worked: false,
      },
    ],
    ...turns,
  ]);
  const mergedEntries = projectTrajectory(
    { rowsById: olderRows, turns: olderTurns, toolTiming: new Map() },
    requests,
  );
  const afterDur = trajectoryTimeline(mergedEntries, olderRows, 'duration');
  const resolvedAfter = trajectorySelectionRange(afterDur, selection);
  assert.ok(resolvedAfter !== null);
  const keysAfter = trajectoryTimelineKeysInRange(afterDur, resolvedAfter);
  assert.equal(keysAfter.has(trajectoryRecordKey('r-late')), true);
  assert.equal(keysAfter.has(trajectoryRecordKey('r-early')), false);
  assert.equal(keysAfter.has(trajectoryRecordKey('r-old')), false);

  const emptyBand = trajectorySelectionFromRange(dur, {
    start: 1_000_002_000,
    end: 1_000_003_000,
  });
  assert.deepEqual(emptyBand, {
    kind: 'time',
    startMs: 1_000_002_000,
    endMs: 1_000_003_000,
  });
});

test('anchored selection and zoom stay locked on the same records when older history is prepended', () => {
  const newer = generateSession(11, 100);
  const newerEntries = projectTrajectory(newer.projection, newer.requests);
  const beforeTimeline = trajectoryTimeline(
    newerEntries,
    newer.projection.rowsById,
    'sequence',
    newer.projection.toolTiming,
  );
  assert.ok(beforeTimeline.spans.length >= 6);

  const targetIndex = Math.floor(beforeTimeline.spans.length / 2);
  const targetSpan = beforeTimeline.spans[targetIndex];
  const selection = trajectorySelectionFromRange(beforeTimeline, {
    start: targetIndex + 0.1,
    end: targetIndex + 0.9,
  });
  assert.deepEqual(selection, {
    kind: 'keys',
    startKey: targetSpan.key,
    endKey: targetSpan.key,
  });

  const zoomAnchor = trajectoryZoomAnchorFromRange(beforeTimeline, {
    start: targetIndex,
    end: targetIndex + 2,
  });
  assert.ok(zoomAnchor !== null);

  const older = generateSession(7, 0);
  const mergedRows = new Map([...older.projection.rowsById, ...newer.projection.rowsById]);
  const mergedTurns = new Map([...older.projection.turns, ...newer.projection.turns]);
  const mergedTiming = new Map([...older.projection.toolTiming, ...newer.projection.toolTiming]);
  const mergedEntries = projectTrajectory(
    { rowsById: mergedRows, turns: mergedTurns, toolTiming: mergedTiming },
    [...older.requests, ...newer.requests],
  );
  const afterTimeline = trajectoryTimeline(mergedEntries, mergedRows, 'sequence', mergedTiming);
  assert.ok(afterTimeline.spans.length > beforeTimeline.spans.length);

  const resolvedAfter = trajectorySelectionRange(afterTimeline, selection);
  assert.ok(resolvedAfter !== null);
  assert.deepEqual(
    [...trajectoryTimelineKeysInRange(afterTimeline, resolvedAfter)],
    [targetSpan.key],
  );

  const zoomedAfter = trajectoryZoomAnchorRange(afterTimeline, zoomAnchor);
  assert.ok(zoomedAfter !== null);
  const targetAfter = afterTimeline.spans.find((s) => s.key === targetSpan.key);
  assert.ok(targetAfter);
  assert.equal(trajectoryOverlaps(zoomedAfter, targetAfter.start, targetAfter.end), true);

  assert.equal(
    trajectorySelectionRange(afterTimeline, {
      kind: 'keys',
      startKey: 'missing-a',
      endKey: 'missing-b',
    }),
    null,
  );
});

test('trajectoryHitTest prefers later-painted overlapping span in the same lane', () => {
  const spans = [
    { key: 'req-1', turnKey: 't1', lane: 1, kind: 'request', start: 0, end: 10_000 },
    { key: 'think-1', turnKey: 't1', lane: 1, kind: 'thinking', start: 8_500, end: 8_500 },
  ];
  const hit = trajectoryHitTest(spans, { start: 0, end: 10_000 }, 1000, 'duration', 851, 26, 52);
  assert.equal(hit?.key, 'think-1');

  const reqHit = trajectoryHitTest(spans, { start: 0, end: 10_000 }, 1000, 'duration', 400, 26, 52);
  assert.equal(reqHit?.key, 'req-1');
});

test('search visibility keeps ancestor tools and owning turn header even when collapsed', () => {
  const { projection, requests } = generateSession(3);
  const entries = projectTrajectory(projection, requests);
  const subtool = entries.find(
    (entry) => entry.kind === 'trajectory-record' && entry.ancestorToolKeys.length > 0,
  );
  assert.ok(subtool, 'seed 3 should include a nested subtool');

  const allTurns = new Set(
    entries.filter((e) => e.kind === 'trajectory-turn').map((e) => e.turnKey),
  );
  const allParents = new Set(
    entries.flatMap((e) => (e.kind === 'trajectory-record' ? e.ancestorToolKeys : [])),
  );
  const visible = visibleTrajectory(
    entries,
    allTurns,
    allParents,
    (entry) => entry.key === subtool.key,
  );
  const visibleKeys = new Set(visible.map((e) => e.key));

  assert.ok(visibleKeys.has(subtool.key));
  for (const ancestorKey of subtool.ancestorToolKeys) {
    const ancestorEntry = entries.find(
      (e) => e.kind === 'trajectory-record' && e.toolKey === ancestorKey,
    );
    assert.ok(ancestorEntry && visibleKeys.has(ancestorEntry.key));
  }
  const owningTurn = entries.find(
    (e) => e.kind === 'trajectory-turn' && e.turnKey === subtool.turnKey,
  );
  assert.ok(owningTurn && visibleKeys.has(owningTurn.key));
});

test('trajectoryOverlaps uses half-open intervals for non-zero spans and closed point checks', () => {
  const window = { start: 10, end: 20 };
  assert.equal(trajectoryOverlaps(window, 9, 10), false);
  assert.equal(trajectoryOverlaps(window, 20, 21), false);
  assert.equal(trajectoryOverlaps(window, 10, 11), true);
  assert.equal(trajectoryOverlaps(window, 19, 20), true);
  assert.equal(trajectoryOverlaps(window, 10, 10), true);
  assert.equal(trajectoryOverlaps(window, 20, 20), true);
  assert.equal(trajectoryOverlaps({ start: 10, end: 10 }, 10, 10), true);
  assert.equal(trajectoryOverlaps({ start: 10, end: 10 }, 11, 11), false);
});

test('duration mode ignores event-log sequence closedAt and handles untimed sessions safely', () => {
  const rowsById = new Map([
    [
      'tool-1',
      {
        key: 'tool-1',
        role: 'tool_call',
        field: 'body',
        text: 'Shell',
        turnId: 't1',
        order: { path: [1], itemIndex: 0 },
        timestamp: 1_700_000_000_000,
        closedAt: 42,
        tool: {
          toolUseId: 'tu-1',
          call: {
            ancestorToolUseIds: [],
            name: 'Shell',
            origin: 'code_mode',
            position: { kind: 'live', sequence: 40 },
            title: null,
            pending: false,
            dispatched: true,
          },
          result: { settlement: 'settled', isError: false, details: { durationMs: 350 } },
        },
      },
    ],
    [
      'tool-2',
      {
        key: 'tool-2',
        role: 'tool_call',
        field: 'body',
        text: 'Read',
        turnId: 't1',
        order: { path: [1], itemIndex: 1 },
        timestamp: 1_700_000_001_000,
        closedAt: 99,
        tool: {
          toolUseId: 'tu-2',
          call: {
            ancestorToolUseIds: [],
            name: 'Read',
            origin: 'code_mode',
            position: { kind: 'live', sequence: 90 },
            title: null,
            pending: false,
            dispatched: true,
          },
          result: { settlement: 'settled', isError: false, details: null },
        },
      },
    ],
  ]);
  const turns = new Map([
    [
      't1',
      {
        turnKey: 't1',
        openingRowId: 'tool-1',
        rowIds: ['tool-1', 'tool-2'],
        active: false,
        outcome: 'completed',
      },
    ],
  ]);

  const entries = projectTrajectory({ rowsById, turns, toolTiming: new Map() }, []);
  const timeline = trajectoryTimeline(entries, rowsById, 'duration');
  const first = timeline.spans.find((s) => s.key === trajectoryRecordKey('tool-1'));
  const second = timeline.spans.find((s) => s.key === trajectoryRecordKey('tool-2'));
  assert.equal(toolRecordedDurationMs(rowsById.get('tool-1')), 350);
  assert.equal(first?.durationMs, 350);
  assert.equal(first.end - first.start, 350);
  assert.equal(second?.durationMs, undefined);
  assert.equal(second.end - second.start, 0);

  const untimedRows = new Map([
    [
      'u1',
      {
        key: 'u1',
        role: 'user',
        field: 'body',
        text: 'hi',
        turnId: 't1',
        order: { path: [1], itemIndex: 0 },
      },
    ],
  ]);
  const untimedEntries = projectTrajectory(
    {
      rowsById: untimedRows,
      turns: new Map([
        [
          't1',
          {
            turnKey: 't1',
            openingRowId: 'u1',
            rowIds: ['u1'],
            active: false,
            outcome: 'completed',
          },
        ],
      ]),
      toolTiming: new Map(),
    },
    [],
  );
  const untimed = trajectoryTimeline(untimedEntries, untimedRows, 'duration');
  assert.equal(untimed.domain, null);
  assert.deepEqual(untimed.spans, []);
});

test('trajectoryTokenBreakdown produces mutually exclusive shares without double counting', () => {
  const segments = trajectoryTokenBreakdown({
    input_tokens: 100,
    cache_read_tokens: 80,
    cache_write_tokens: 10,
    output_tokens: 50,
    reasoning_tokens: 20,
  });
  const byKey = new Map(segments.map((s) => [s.key, s]));
  assert.equal(byKey.get('input')?.count, 10);
  assert.equal(byKey.get('cacheRead')?.count, 80);
  assert.equal(byKey.get('cacheWrite')?.count, 10);
  assert.equal(byKey.get('output')?.count, 30);
  assert.equal(byKey.get('reasoning')?.count, 20);
  const totalCount = segments.reduce((sum, s) => sum + s.count, 0);
  const totalShare = segments.reduce((sum, s) => sum + s.share, 0);
  assert.equal(totalCount, 150);
  assert.ok(Math.abs(totalShare - 1) < 1e-12);

  const clamped = trajectoryTokenBreakdown({
    input_tokens: 50,
    cache_read_tokens: 80,
    output_tokens: 10,
    reasoning_tokens: 20,
  });
  assert.equal(
    clamped.find((s) => s.key === 'input'),
    undefined,
  );
  assert.equal(
    clamped.find((s) => s.key === 'output'),
    undefined,
  );
  assert.equal(clamped.find((s) => s.key === 'cacheRead')?.count, 80);
  assert.equal(clamped.find((s) => s.key === 'reasoning')?.count, 20);
  assert.deepEqual(trajectoryTokenBreakdown(null), []);
});

test('trajectoryRecordKind classifies every row kind', () => {
  assert.equal(trajectoryRecordKind({ role: 'user', field: 'body' }), 'user');
  assert.equal(trajectoryRecordKind({ role: 'assistant', field: 'thinking' }), 'thinking');
  assert.equal(trajectoryRecordKind({ role: 'assistant', field: 'body' }), 'assistant');
  assert.equal(trajectoryRecordKind({ role: 'system', field: 'body' }), 'system');
  assert.equal(trajectoryRecordKind({ role: 'compaction', field: 'body' }), 'compaction');
  assert.equal(trajectoryRecordKind({ role: 'failure', field: 'body' }), 'failure');
  assert.equal(
    trajectoryRecordKind({
      role: 'tool_call',
      field: 'body',
      tool: { call: { ancestorToolUseIds: [] } },
    }),
    'tool',
  );
  assert.equal(
    trajectoryRecordKind({
      role: 'tool_call',
      field: 'body',
      tool: { call: { ancestorToolUseIds: ['parent'] } },
    }),
    'subtool',
  );
});

test('trajectoryRequestThroughput matches ContextGauge output_tokens / modelTimeMs', () => {
  const speed = trajectoryRequestThroughput({
    at: 6144,
    outcome: 'success',
    modelTimeMs: 6144,
    usage: { output_tokens: 135, reasoning_tokens: 26 },
  });
  assert.ok(speed !== null && Math.abs(speed - (135 * 1000) / 6144) < 1e-12);

  assert.equal(
    trajectoryRequestThroughput({
      at: 6144,
      outcome: 'success',
      modelTimeMs: null,
      usage: { output_tokens: 135 },
    }),
    null,
  );
  assert.equal(
    trajectoryRequestThroughput({
      at: 6144,
      outcome: 'success',
      modelTimeMs: 0,
      usage: { output_tokens: 135 },
    }),
    null,
  );
  assert.equal(
    trajectoryRequestThroughput({
      at: 6144,
      outcome: 'success',
      modelTimeMs: 6144,
      usage: { output_tokens: 0 },
    }),
    0,
  );
  assert.equal(
    trajectoryRequestThroughput({
      at: 6144,
      outcome: 'success',
      modelTimeMs: 6144,
      usage: { output_tokens: null },
    }),
    null,
  );
  assert.equal(trajectoryRequestThroughput(null), null);
  assert.equal(trajectoryRequestThroughput(undefined), null);
});
