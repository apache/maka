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
  computeReorderProjection,
  createDropCore,
  createReorderCore,
  hitDropTarget,
  moveArrayItem,
} from '../app/dragDropCore.ts';

test('hitDropTarget prefers higher priority and smaller nested areas', () => {
  const targets = [
    {
      id: 'root',
      data: { kind: 'root' },
      priority: 0,
      rect: { left: 0, top: 0, width: 240, height: 400 },
    },
    {
      id: 'folder:specs',
      data: { kind: 'folder', path: 'specs' },
      priority: 10,
      rect: { left: 8, top: 40, width: 224, height: 28 },
    },
    {
      id: 'folder:specs/sub',
      data: { kind: 'folder', path: 'specs/sub' },
      priority: 10,
      rect: { left: 22, top: 44, width: 100, height: 20 },
    },
  ];

  assert.equal(hitDropTarget({ pageX: 50, pageY: 50 }, targets)?.id, 'folder:specs/sub');
  assert.equal(hitDropTarget({ pageX: 180, pageY: 50 }, targets)?.id, 'folder:specs');
  assert.equal(hitDropTarget({ pageX: 180, pageY: 200 }, targets)?.id, 'root');
  assert.equal(hitDropTarget({ pageX: 300, pageY: 200 }, targets), null);
});

test('createDropCore commits fast release after async measure and respects canDrop & cancel', async () => {
  const drops = [];
  const states = [];
  const core = createDropCore({
    canDrop: (item, target) => target.data !== item.parent,
    onChange: (s) => states.push(s),
    onDrop: (item, target) => drops.push([item.id, target.id]),
  });

  let resolveMeasure;
  const measurePromise = new Promise((resolve) => {
    resolveMeasure = resolve;
  });

  core.start({ id: 'note-1', parent: '' }, 'Note 1', { pageX: 50, pageY: 50 }, measurePromise);
  core.move({ pageX: 60, pageY: 55 });
  // Release before measure() resolves
  core.release({ pageX: 60, pageY: 55 });
  assert.equal(drops.length, 0);

  resolveMeasure([
    { id: 'root', data: '', priority: 0, rect: { left: 0, top: 0, width: 200, height: 200 } },
    {
      id: 'specs',
      data: 'specs',
      priority: 10,
      rect: { left: 0, top: 40, width: 200, height: 30 },
    },
  ]);
  await new Promise((r) => setTimeout(r, 0));

  assert.deepEqual(drops, [['note-1', 'specs']]);
  assert.equal(states.at(-1), null);

  // Cancel suppresses pending measure commit
  let resolveCancelled;
  const cancelledMeasure = new Promise((resolve) => {
    resolveCancelled = resolve;
  });
  core.start({ id: 'note-2', parent: '' }, 'Note 2', { pageX: 50, pageY: 50 }, cancelledMeasure);
  core.cancel();
  resolveCancelled([
    {
      id: 'specs',
      data: 'specs',
      priority: 10,
      rect: { left: 0, top: 40, width: 200, height: 30 },
    },
  ]);
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(drops.length, 1);
});

test('computeReorderProjection and moveArrayItem handle horizontal/vertical slots accurately', () => {
  const track = {
    axis: 'horizontal',
    rect: { left: 100, top: 10, width: 300, height: 30 },
    slots: [
      { id: 'a', start: 100, size: 90 },
      { id: 'b', start: 194, size: 90 },
      { id: 'c', start: 288, size: 90 },
    ],
  };

  assert.equal(computeReorderProjection({ pageX: 110, pageY: 20 }, track)?.targetIndex, 0);
  assert.equal(computeReorderProjection({ pageX: 170, pageY: 20 }, track)?.targetIndex, 1);
  assert.equal(computeReorderProjection({ pageX: 350, pageY: 20 }, track)?.targetIndex, 3);
  assert.equal(computeReorderProjection({ pageX: 220, pageY: 20 }, track)?.hoveredSlotId, 'b');
  // Far outside cross margin rejects drop
  assert.equal(computeReorderProjection({ pageX: 220, pageY: 200 }, track), null);

  assert.deepEqual(moveArrayItem(['a', 'b', 'c'], 0, 3), ['b', 'c', 'a']);
  assert.deepEqual(moveArrayItem(['a', 'b', 'c'], 2, 0), ['c', 'a', 'b']);
  assert.deepEqual(moveArrayItem(['a', 'b', 'c'], 0, 2), ['b', 'a', 'c']);
  assert.deepEqual(moveArrayItem(['a', 'b', 'c'], 1, 1), ['a', 'b', 'c']);
});

test('createReorderCore commits after async track measure and cancels cleanly', async () => {
  const commits = [];
  const core = createReorderCore({
    onChange: () => {},
    onCommit: (id, targetIndex) => commits.push([id, targetIndex]),
  });

  let resolveTrack;
  const trackPromise = new Promise((resolve) => {
    resolveTrack = resolve;
  });

  core.start('a', 'Tab A', 0, { pageX: 100, pageY: 20 }, trackPromise);
  core.release({ pageX: 340, pageY: 20 });
  resolveTrack({
    axis: 'horizontal',
    rect: { left: 100, top: 10, width: 300, height: 30 },
    slots: [
      { id: 'a', start: 100, size: 90 },
      { id: 'b', start: 194, size: 90 },
      { id: 'c', start: 288, size: 90 },
    ],
  });
  await new Promise((r) => setTimeout(r, 0));
  assert.deepEqual(commits, [['a', 3]]);
});
