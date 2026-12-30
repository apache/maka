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
  nextPreviewTarget,
  selectPreviewTarget,
  targetKey,
} from '../app/screens/chats/computerPreviewTarget.ts';
import type { ComputerStageSnapshot } from '../../../../packages/plugin-sdk/src/generated/runtime';

test('a pinned target follows its new revision and releases to the active target when removed', () => {
  const stage = (revision: number, includePinned: boolean) =>
    ({
      activeTargetId: 'active',
      targets: [
        { id: 'active', revision: 1 },
        ...(includePinned ? [{ id: 'pinned', revision }] : []),
      ],
    }) as ComputerStageSnapshot;
  const initial = stage(1, true);
  const pinned = { stage: initial, target: initial.targets[1]!, mode: 'pinned' as const };
  const updated = nextPreviewTarget(pinned, stage(2, true))!;
  assert.equal(updated.target.revision, 2);
  assert.equal(updated.mode, 'pinned');
  const released = nextPreviewTarget(updated, stage(2, false))!;
  assert.equal(released.target.id, 'active');
  assert.equal(released.mode, 'follow');
});

test('a manual selection is released when the active target changes', () => {
  const before = {
    activeTargetId: 'a',
    targets: [
      { id: 'a', revision: 1 },
      { id: 'b', revision: 1 },
    ],
  } as ComputerStageSnapshot;
  const previous = { stage: before, target: before.targets[1]!, mode: 'selected' as const };
  const after = { ...before, activeTargetId: 'a' };
  assert.equal(nextPreviewTarget(previous, after)?.target.id, 'b');
  const switched = nextPreviewTarget(previous, {
    ...before,
    activeTargetId: 'a2',
    targets: [...before.targets, { id: 'a2', revision: 1 } as (typeof before.targets)[number]],
  });
  assert.equal(switched?.target.id, 'a2');
  assert.equal(switched?.mode, 'follow');
});

test('only a changed live menu choice produces a preview selection', () => {
  const stage = {
    activeTargetId: 'a',
    targets: [
      { id: 'a', revision: 1 },
      { id: 'b', revision: 2 },
    ],
  } as ComputerStageSnapshot;
  const current = nextPreviewTarget(null, stage)!;
  const key = targetKey(current.target);
  assert.equal(selectPreviewTarget(current, key), undefined);
  assert.equal(selectPreviewTarget(current, 'follow'), undefined);
  assert.equal(selectPreviewTarget(current, JSON.stringify(['b', 1])), undefined);
  const pinned = selectPreviewTarget(current, 'pin:' + key)!;
  assert.equal(pinned.mode, 'pinned');
  assert.equal(selectPreviewTarget(pinned, 'pin:' + key), undefined);
  const moved = selectPreviewTarget(pinned, targetKey(stage.targets[1]!))!;
  assert.equal(moved.mode, 'pinned');
  assert.equal(moved.target.id, 'b');
  assert.deepEqual(selectPreviewTarget(moved, 'follow'), current);
});
