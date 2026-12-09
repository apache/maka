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
  projectTrajectory,
  trajectoryOverlaps,
  trajectoryRecordKind,
  trajectoryTimeline,
  trajectoryTimelineKeysInRange,
  trajectoryTimelineTurnsInRange,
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

function generateSession(seed) {
  const rand = mulberry32(seed);
  const turnCount = 1 + Math.floor(rand() * 5);
  const rowsById = new Map();
  const turns = new Map();
  const requests = [];
  let clock = 1_700_000_000_000;
  let seq = 1;

  for (let t = 1; t <= turnCount; t++) {
    if (t > 1 && rand() < 0.6) {
      // Multi-minute or multi-hour idle gap between turns.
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
        const toolEnd = toolStart + 30 + Math.floor(rand() * 900);
        const rowId = `tr-${t}-${s}-${k}`;
        rowsById.set(rowId, {
          key: rowId,
          role: 'tool_call',
          field: 'body',
          text: `run ${toolUseId}`,
          turnId: turnKey,
          order: { path: [t], itemIndex: itemIndex++ },
          timestamp: toolStart,
          closedAt: toolEnd,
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
              position: { kind: 'live', sequence: seq++ },
              isError: rand() < 0.15,
              image: false,
              images: 0,
            },
          },
        });
        activeToolIds.push(toolUseId);
        clock = toolEnd + 20;
      }

      const asId = `as-${t}-${s}`;
      rowsById.set(asId, {
        key: asId,
        role: 'assistant',
        field: 'body',
        text: `reply ${t}.${s}`,
        turnId: turnKey,
        order: { path: [t], itemIndex: itemIndex++ },
        timestamp: Math.max(clock, reqEnd),
      });
      clock = Math.max(clock, reqEnd) + 50;
    }

    turns.set(turnKey, {
      turnKey,
      active: false,
      timing: { startedAt: turnStart, finished: { at: clock, outcome: 'completed' } },
    });
  }

  return { projection: { entries: [], rowsById, turns }, requests };
}

test('trajectory projection and 3-lane timeline invariants hold across seeded multi-turn sessions', () => {
  for (let seed = 1; seed <= 50; seed++) {
    const { projection, requests } = generateSession(seed);
    const entries = projectTrajectory(projection, requests);

    const turnEntries = entries.filter((e) => e.kind === 'trajectory-turn');
    const reqEntries = entries.filter((e) => e.kind === 'trajectory-request');
    const recEntries = entries.filter((e) => e.kind === 'trajectory-record');

    // Sequential 1-based numbering and exact per-turn accounting.
    turnEntries.forEach((turn, idx) => {
      assert.equal(turn.turnIndex, idx + 1);
      assert.equal(turn.recordCount, recEntries.filter((r) => r.turnKey === turn.turnKey).length);
      assert.equal(turn.requestCount, reqEntries.filter((r) => r.turnKey === turn.turnKey).length);
    });
    reqEntries.forEach((req, idx) => assert.equal(req.requestIndex, idx + 1));

    // Exact nested subcall counts and kind classification.
    for (const rec of recEntries) {
      const row = projection.rowsById.get(rec.rowId);
      assert.ok(row && !(row.field === 'thinking' && !row.text.trim()));
      const expectedKind =
        row.tool && (row.tool.call?.ancestorToolUseIds.length ?? 0) > 0 ? 'subtool' : undefined;
      if (expectedKind) assert.equal(trajectoryRecordKind(row), expectedKind);
      if (rec.toolKey) {
        const descendants = recEntries.filter((other) =>
          other.ancestorToolKeys.includes(rec.toolKey),
        ).length;
        assert.equal(rec.subcallCount, descendants);
      }
    }

    // Folding all turns leaves only turn headers; search preserves ancestor tools and owning turn.
    const allTurnsCollapsed = visibleTrajectory(
      entries,
      new Set(turnEntries.map((t) => t.turnKey)),
      new Set(),
    );
    assert.deepEqual(
      allTurnsCollapsed.map((e) => e.key),
      turnEntries.map((t) => t.key),
    );

    // Sequence mode invariants.
    const seq = trajectoryTimeline(entries, (id) => projection.rowsById.get(id), 'sequence');
    assert.deepEqual(seq.domain, { start: 0, end: seq.spans.length });
    for (let i = 0; i < seq.spans.length; i++) {
      const span = seq.spans[i];
      assert.equal(span.start, i);
      assert.equal(span.end, i + 1);
      assert.ok(span.lane === 0 || span.lane === 1 || span.lane === 2);
      if (span.firstToken != null) {
        assert.ok(span.firstToken >= span.start && span.firstToken <= span.end);
      }
    }
    assert.equal(seq.turnBoundaries.length, turnEntries.length);

    // Duration mode invariants: monotonic starts, bounded idle gaps, TTFT inside span.
    const dur = trajectoryTimeline(entries, (id) => projection.rowsById.get(id), 'duration');
    assert.ok(dur.domain !== null);
    let maxEnd = dur.spans[0].end;
    for (let i = 0; i < dur.spans.length; i++) {
      const span = dur.spans[i];
      assert.ok(span.start >= dur.domain.start && span.end <= dur.domain.end);
      if (i > 0) {
        assert.ok(span.start >= dur.spans[i - 1].start);
        assert.ok(span.start - maxEnd <= 3_000, `uncompressed gap ${span.start - maxEnd}ms`);
      }
      if (span.end > maxEnd) maxEnd = span.end;
      if (span.firstToken != null) {
        assert.ok(span.firstToken >= span.start && span.firstToken <= span.end);
      }
    }

    // Range selection dimming invariants (both modes).
    for (const tl of [seq, dur]) {
      assert.equal(trajectoryTimelineKeysInRange(tl, null), null);
      assert.equal(trajectoryTimelineTurnsInRange(tl, null), null);
      const fullKeys = trajectoryTimelineKeysInRange(tl, tl.domain);
      assert.equal(fullKeys?.size, tl.spans.length);

      const mid = tl.domain.start + (tl.domain.end - tl.domain.start) / 2;
      const sub = { start: tl.domain.start, end: mid };
      const subKeys = trajectoryTimelineKeysInRange(tl, sub);
      const subTurns = trajectoryTimelineTurnsInRange(tl, sub);
      for (const span of tl.spans) {
        const overlaps = trajectoryOverlaps(sub, span.start, span.end);
        assert.equal(subKeys.has(span.key), overlaps);
        if (overlaps && span.turnKey !== null) assert.ok(subTurns.has(span.turnKey));
      }
    }
  }
});
