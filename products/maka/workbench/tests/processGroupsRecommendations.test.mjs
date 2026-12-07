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

function row(overrides) {
  return {
    key: overrides.key ?? `row-${overrides.sequence}`,
    field: 'body',
    role: 'user',
    text: '',
    turnId: 'turn-1',
    sequence: 1,
    position: { kind: 'live', sequence: overrides.sequence ?? 1, fact: 'f', itemIndex: 0 },
    order: { path: [overrides.sequence ?? 1], itemIndex: 0 },
    ...overrides,
  };
}

test('attaches recommendations only to the first process group of a turn', () => {
  const recommendations = {
    tools: ['NoteRead', 'NoteWrite'],
    skills: [{ reference: 'user:agents:review', name: 'deep-code-review' }],
  };
  const projected = projectProcessGroups({
    rows: [
      row({ sequence: 1, role: 'user', text: 'check notes', recommendations }),
      row({
        sequence: 2,
        role: 'tool_call',
        field: 'tool',
        tool: {
          toolUseId: 'tu-1',
          call: {
            name: 'exec',
            dispatched: true,
            ancestorToolUseIds: [],
            position: { kind: 'live', sequence: 2, fact: 'f', itemIndex: 0 },
          },
        },
      }),
      row({ sequence: 3, role: 'assistant', field: 'body', text: 'Working on it.' }),
      row({
        sequence: 4,
        role: 'tool_call',
        field: 'tool',
        tool: {
          toolUseId: 'tu-2',
          call: {
            name: 'exec',
            dispatched: true,
            ancestorToolUseIds: [],
            position: { kind: 'live', sequence: 4, fact: 'f', itemIndex: 0 },
          },
        },
      }),
      row({ sequence: 5, role: 'assistant', field: 'body', text: 'Done.', finalOutput: true }),
    ],
    toolActivity: [],
    activeTurnId: null,
  });

  const groups = projected.entries.filter((entry) => entry.kind === 'process');
  assert.equal(groups.length, 2);
  assert.deepEqual(groups[0].recommendations, recommendations);
  assert.equal(groups[1].recommendations, undefined);
});

test('emits a standalone workgroup when a turn has recommendations without tool calls', () => {
  const recommendations = {
    tools: ['WebFetch'],
    skills: [],
  };
  const projected = projectProcessGroups({
    rows: [
      row({ sequence: 1, role: 'user', text: 'summarize this', recommendations }),
      row({
        sequence: 2,
        role: 'assistant',
        field: 'body',
        text: 'Here you go.',
        finalOutput: true,
      }),
    ],
    toolActivity: [],
    activeTurnId: null,
  });

  const groups = projected.entries.filter((entry) => entry.kind === 'process');
  assert.equal(groups.length, 1);
  assert.deepEqual(groups[0].recommendations, recommendations);
  assert.equal(projected.entries[0].kind, 'message');
  assert.equal(projected.entries[1].kind, 'process');
  assert.equal(projected.entries[2].kind, 'message');
});

test('standalone recommendation group stays closed while active and preserves key when first tool arrives', () => {
  const recommendations = {
    tools: ['NoteRead'],
    skills: [{ reference: 'bundled:maka-theme', name: 'maka-theme' }],
  };
  const userRow = row({ sequence: 1, role: 'user', text: 'check theme', recommendations });

  const frame1 = projectProcessGroups({
    rows: [userRow],
    toolActivity: [],
    activeTurnId: 'turn-1',
  });
  const standalone = frame1.entries.find((entry) => entry.kind === 'process');
  assert.ok(standalone);
  assert.equal(standalone.closed, true);
  assert.deepEqual(standalone.recommendations, recommendations);

  const toolRow1 = row({
    sequence: 2,
    role: 'tool_call',
    field: 'tool',
    tool: {
      toolUseId: 'tu-1',
      call: {
        name: 'exec',
        dispatched: true,
        ancestorToolUseIds: [],
        position: { kind: 'live', sequence: 2, fact: 'f', itemIndex: 0 },
      },
    },
  });
  const frame2 = projectProcessGroups({
    rows: [userRow, toolRow1],
    toolActivity: [],
    activeTurnId: 'turn-1',
    previous: frame1.entries,
  });
  const groupAfterFirstTool = frame2.entries.find((entry) => entry.kind === 'process');
  assert.ok(groupAfterFirstTool);
  assert.equal(groupAfterFirstTool.key, standalone.key);
  assert.deepEqual(groupAfterFirstTool.recommendations, recommendations);

  const toolRow2 = row({
    sequence: 3,
    role: 'tool_call',
    field: 'tool',
    tool: {
      toolUseId: 'tu-2',
      call: {
        name: 'exec',
        dispatched: true,
        ancestorToolUseIds: [],
        position: { kind: 'live', sequence: 3, fact: 'f', itemIndex: 0 },
      },
    },
  });
  const frame3 = projectProcessGroups({
    rows: [userRow, toolRow1, toolRow2],
    toolActivity: [],
    activeTurnId: 'turn-1',
    previous: frame2.entries,
  });
  const groupAfterSecondTool = frame3.entries.find((entry) => entry.kind === 'process');
  assert.ok(groupAfterSecondTool);
  assert.equal(groupAfterSecondTool.key, standalone.key);
});
