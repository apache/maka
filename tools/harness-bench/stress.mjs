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

export const stressSuites = ['deep-grind', 'burst-flood', 'cliff-ramp', 'chaos-storm', 'firehose'];

export function stressParameters(
  suite,
  {
    turns = {
      'deep-grind': 1000,
      'burst-flood': 20,
      'cliff-ramp': 24,
      'chaos-storm': 48,
      firehose: 80,
    }[suite],
    parallel = suite === 'burst-flood' ? 64 : 16,
    outputBytes = {
      'deep-grind': 524_288,
      'burst-flood': 1_048_576,
      'chaos-storm': 524_288,
      'cliff-ramp': 131_072,
    }[suite] ?? 16_384,
    messages = 1,
  } = {},
) {
  return { turns, parallel, outputBytes, ...(suite === 'deep-grind' ? { messages } : {}) };
}

export function generateStressScenario(suite, options) {
  const { turns, parallel, outputBytes, messages = 1 } = stressParameters(suite, options);
  const spec = {
    version: 1,
    scenario: suite,
    seed: 42,
    fixture: suite + '-v1',
    track: 'native',
    fixtures: {},
    steps: [],
    faults: [],
  };
  const marker = suite.toUpperCase().replaceAll('-', '_') + '_OK';
  if (suite === 'chaos-storm') {
    const starts = [1];
    for (let start = 9; start + 2 <= turns; start += 8) starts.push(start);
    spec.faults = starts.flatMap((turn) => [
      { step: 'turn-' + turn, attempt: 1, emit: 'http429' },
      { step: 'turn-' + (turn + 1), attempt: 1, emit: 'http503' },
      { step: 'turn-' + (turn + 2), attempt: 1, at: 'afterFirstCompleteCall', emit: 'disconnect' },
    ]);
  }
  const disconnectSteps = new Set(
    spec.faults.filter((fault) => fault.emit === 'disconnect').map((fault) => fault.step),
  );
  const step = (action) => {
    const id = 'turn-' + (spec.steps.length + 1);
    // Each disconnect publishes one complete call from this batch.
    if (disconnectSteps.has(id))
      action = { parallelBatch: [action, file(id + '-disjoint.txt', 'chaos-disjoint\n')] };
    spec.steps.push({ id, ...action });
  };
  const file = (path, content) => {
    spec.fixtures[path] = { kind: 'file', path, content };
    return { readFile: { path, expectMarker: content.trimEnd() } };
  };
  const shell = (commandId, command) => {
    spec.fixtures[commandId] = { kind: 'command', command };
    return { shell: { commandId } };
  };
  const large = () => {
    spec.fixtures.output = {
      kind: 'largeOutput',
      pattern: 'benchmark 東京🦀 résumé 0123456789abcdef\n',
    };
    return { largeOutput: { fixture: 'output', bytes: outputBytes } };
  };
  const write = (path, content) => ({ writeFile: { path, content } });
  const edit = (path, old, replacement) => ({ editFile: { path, old, new: replacement } });

  if (suite === 'burst-flood') {
    const largePerTurn = parallel >= 16 ? 4 : 1;
    for (let turn = 1; turn <= turns; turn++) {
      const actions = Array.from({ length: largePerTurn }, () => large());
      for (let i = largePerTurn; i < parallel; i++) {
        const id = turn + '-' + i;
        if (i % 4 === 1)
          actions.push(file('burst-input-' + id + '.txt', 'burst-source=' + id + '\n'));
        else if (i % 4 === 2)
          actions.push(write('burst-output-' + id + '.txt', 'burst-result=' + id + '\n'));
        else actions.push(shell('probe-' + id, "printf 'burst-probe-" + id + "'"));
      }
      step({ parallelBatch: actions });
    }
  } else if (suite === 'firehose') {
    const payload = '東京🦀 café \\"quoted\\" \\n '.repeat(256);
    for (let turn = 1; turn <= turns; turn++) {
      step(write('firehose-' + turn + '.txt', turn + ' ' + payload + '\n'));
    }
  } else {
    let path;
    let current;
    for (let turn = 1; turn <= turns; turn++) {
      if (suite === 'chaos-storm' && (turn === 4 || (turns >= 21 && turn === 20))) {
        step({ badToolCall: { mode: 'wrongType', expectHandling: 'toolError' } });
      } else if (suite === 'chaos-storm' && (turn === 5 || (turns >= 21 && turn === 21))) {
        step({ unknownTool: { name: 'bench_unknown_chaos_tool', expectHandling: 'toolError' } });
      } else if (suite === 'chaos-storm' && turns >= 16 && turn % 8 === 0) {
        step(large());
      } else if (suite === 'deep-grind' && turn % 5 === 0) {
        step(large());
      } else if (suite === 'cliff-ramp' && turn % 6 === 0) {
        step(large());
      } else if (turn === 1 || turn % (suite === 'deep-grind' ? 5 : 4) === 1) {
        path = 'state-' + turn + '.txt';
        current = 'state=seed-' + turn;
        step(file(path, current + '\n'));
      } else if (turn % (suite === 'deep-grind' ? 5 : 4) === 2) {
        current = 'state=written-' + turn;
        step(write(path, current + '\n'));
      } else if (turn % (suite === 'deep-grind' ? 5 : 4) === 3) {
        const next = 'state=edited-' + turn;
        step(edit(path, current, next));
        current = next;
      } else {
        step(shell('verify-' + turn, "grep -Fx -- '" + current + "' '" + path + "'"));
      }
    }
  }
  const text = suite === 'firehose' ? '東京🦀 café '.repeat(128) + marker : marker;
  // Split the turns evenly across user messages; later messages start with the full earlier history.
  for (let part = messages - 1; part >= 1; part--) {
    const partMarker = marker.replace(/_OK$/, '_PART_' + part + '_OK');
    spec.steps.splice(Math.floor((turns * part) / messages), 0, {
      id: 'message-' + part,
      finalAnswer: {
        text: partMarker,
        expectMarkers: [partMarker],
        thenUserMessage: 'Continue the benchmark task with part ' + (part + 1) + '.',
      },
    });
  }
  spec.steps.push({ id: 'done', finalAnswer: { text, expectMarkers: [marker] } });
  return spec;
}

export async function climbCliff({ adapters, steps, runStage, signal }) {
  const rows = adapters.map(({ id }) => ({
    harness: id,
    maxPassedLanes: null,
    breakingPoint: null,
    stages: [],
  }));
  climb: for (const lanes of steps) {
    for (const row of rows) {
      if (signal.aborted) break climb;
      if (row.breakingPoint) continue;
      const stage = await runStage(row.harness, lanes);
      row.stages.push(stage);
      if (stage.passed) row.maxPassedLanes = lanes;
      else row.breakingPoint = stage;
    }
  }
  const passingMakespan = (row) =>
    row.stages.findLast((stage) => stage.passed)?.batchMakespanMs ?? Infinity;
  return rows.sort(
    (a, b) =>
      (b.maxPassedLanes ?? 0) - (a.maxPassedLanes ?? 0) ||
      passingMakespan(a) - passingMakespan(b) ||
      a.harness.localeCompare(b.harness),
  );
}
