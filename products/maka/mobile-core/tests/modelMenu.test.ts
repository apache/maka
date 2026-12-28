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
import { thinkingLevel, withThinkingLevel } from '../../workbench/app/modelSelectionCore.ts';
import { choiceMenuItems, modelOption } from '../app/state/modelMenu.ts';
import {
  resolveModelSelection,
  roleBackendThinking,
  withRoleBackendThinking,
} from '../app/state/modelSelection.ts';

const model = (connectionId: string, modelId: string, hostRootId?: string) =>
  modelOption(
    {
      label: 'Pro',
      sourceName: 'Lab',
      hostName: hostRootId && 'Mac',
      selection: { kind: 'model', connectionId, modelId, hostRootId },
      thinkingLevels: [],
    },
    JSON.stringify([hostRootId, connectionId, modelId]),
  );

test('one source stays flat and distinguishes equal model labels', () => {
  const first = model('a', 'v1');
  const second = model('a', 'v2');
  const items = choiceMenuItems([first, second], second.id);
  assert.deepEqual(
    items.map((row) => [row.label, row.checked, row.items]),
    [
      ['Pro · v1', false, undefined],
      ['Pro · v2', true, undefined],
    ],
  );
});

test('source menus keep defaults at root, preserve leaf IDs and check only the selected host', () => {
  const follow = { id: '', label: 'Follow default' };
  const local = model('a', 'v1');
  const other = model('b', 'v1');
  const remote = model('a', 'v1', 'remote');
  const external = modelOption(
    {
      label: 'Default',
      sourceName: 'Native CLI',
      thinkingLevels: [],
      selection: {
        kind: 'executor',
        selection: { executor: 'external', settings: { runtime: 'codex' } },
      },
    },
    'external',
  );
  const items = choiceMenuItems([follow, local, other, remote, external], remote.id);
  assert.deepEqual(
    items.map((row) => row.label),
    ['Follow default', 'Lab', 'Lab (2)', 'Mac · Lab', 'Native CLI'],
  );
  assert.equal(items[0].id, '');
  const leaves = items.flatMap((row) => row.items ?? []);
  assert.deepEqual(
    leaves.map((row) => row.id),
    [local.id, other.id, remote.id, external.id],
  );
  assert.deepEqual(
    leaves.filter((row) => row.checked).map((row) => row.id),
    [remote.id],
  );
});

function executor(model: string, hostRootId?: string, level?: string) {
  return {
    kind: 'executor' as const,
    selection: {
      executor: 'external',
      hostRootId,
      settings: { runtime: 'codex', model, thinkingLevel: level },
    },
  };
}

const executors = [undefined, 'remote'].map((hostRootId) => ({
  label: 'Alpha',
  sourceName: 'Native CLI',
  hostRootId,
  selection: executor('alpha', hostRootId),
  aliases: [executor('alpha-high', hostRootId, 'high')],
  thinkingLevels: ['low', 'high'],
}));

test('changing or clearing effort keeps the remote executor despite a local namesake', () => {
  const selected = resolveModelSelection(executors[1].selection, executors)!;
  const edited = withThinkingLevel(selected.backend, 'low');
  assert.deepEqual(edited, executor('alpha', 'remote', 'low'));
  const cleared = withThinkingLevel(edited, null);
  assert.equal(resolveModelSelection(cleared, executors)?.choice, executors[1]);
  assert.equal(thinkingLevel(cleared), null);
});

test('role aliases imply effort only when unset and resolve to the canonical model before editing', () => {
  const implicit = resolveModelSelection(executor('alpha-high', 'remote'), executors, 'local')!;
  assert.equal(implicit.backend.kind, 'executor');
  assert.equal(roleBackendThinking(implicit.backend), 'high');
  const edited = withRoleBackendThinking(implicit.backend, 'low');
  assert.deepEqual(edited, executor('alpha', 'remote', 'low'));
  const explicit = resolveModelSelection(
    executor('alpha-high', 'local', 'low'),
    executors,
    'local',
  )!;
  assert.deepEqual(explicit.backend, executor('alpha', 'local', 'low'));
});

test('a role pinned to this computer stays pinned when its alias is saved or edited', () => {
  const pinned = resolveModelSelection(executor('alpha-high', 'local'), executors, 'local')!;
  assert.deepEqual(pinned.backend, executor('alpha', 'local', 'high'));
  assert.deepEqual(
    withRoleBackendThinking(pinned.backend, 'low'),
    executor('alpha', 'local', 'low'),
  );
  const unpinned = resolveModelSelection(executor('alpha-high'), executors, 'local')!;
  assert.deepEqual(unpinned.backend, executor('alpha', undefined, 'high'));
});
