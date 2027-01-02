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
  carriedIndex,
  reorderShifts,
  hitDropTarget,
  intersectRect,
  moveArrayItem,
} from '../app/dragDropCore.ts';

test('intersectRect clips overlapping rects and rejects disjoint ones', () => {
  assert.deepEqual(
    intersectRect(
      { left: 10, top: 80, width: 200, height: 40 },
      { left: 0, top: 100, width: 240, height: 200 },
    ),
    { left: 10, top: 100, width: 200, height: 20 },
  );
  assert.equal(
    intersectRect(
      { left: 10, top: 10, width: 200, height: 40 },
      { left: 0, top: 100, width: 240, height: 200 },
    ),
    null,
  );
});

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

test('createDropCore does not fall through to enclosing container when topmost target rejects drop', async () => {
  const drops = [];
  const states = [];
  const core = createDropCore({
    canDrop: (item, target) => target.data !== item.parent,
    onChange: (s) => states.push(s),
    onDrop: (item, target) => drops.push([item.id, target.id]),
  });

  const targets = [
    { id: 'root:area', data: '', priority: 0, rect: { left: 0, top: 0, width: 240, height: 400 } },
    {
      id: 'folder:specs',
      data: 'specs',
      priority: 10,
      rect: { left: 0, top: 40, width: 240, height: 28 },
    },
    {
      id: 'note-folder:specs/other',
      data: 'specs',
      priority: 8,
      rect: { left: 0, top: 68, width: 240, height: 28 },
    },
  ];

  // Dragging a note already in "specs" onto "folder:specs" or a sibling note inside "specs"
  // must stay a no-op instead of falling through to "root:area".
  core.start(
    { id: 'specs/a', parent: 'specs' },
    'A',
    { pageX: 40, pageY: 50 },
    Promise.resolve(targets),
  );
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(states.at(-1)?.target, null);

  core.move({ pageX: 40, pageY: 80 });
  assert.equal(states.at(-1)?.target, null);

  core.release({ pageX: 40, pageY: 50 });
  assert.equal(drops.length, 0);

  // Moving below the folder rows into root:area itself still succeeds.
  core.start(
    { id: 'specs/a', parent: 'specs' },
    'A',
    { pageX: 40, pageY: 50 },
    Promise.resolve(targets),
  );
  await new Promise((r) => setTimeout(r, 0));
  core.move({ pageX: 40, pageY: 200 });
  assert.equal(states.at(-1)?.target?.id, 'root:area');
  core.release({ pageX: 40, pageY: 200 });
  assert.deepEqual(drops, [['specs/a', 'root:area']]);
});

test('createDropCore invalidation drops stale bounds and release waits for fresh measure', async () => {
  const drops = [];
  const core = createDropCore({
    onChange: () => {},
    onDrop: (item, target) => drops.push([item.id, target.id]),
  });

  core.start(
    { id: 'note-1' },
    'Note 1',
    { pageX: 50, pageY: 50 },
    Promise.resolve([
      {
        id: 'old-folder',
        data: 'old',
        priority: 10,
        rect: { left: 0, top: 40, width: 200, height: 30 },
      },
    ]),
  );
  await new Promise((r) => setTimeout(r, 0));

  let resolveStale;
  const stalePromise = new Promise((resolve) => {
    resolveStale = resolve;
  });
  let resolveFresh;
  const freshPromise = new Promise((resolve) => {
    resolveFresh = resolve;
  });

  core.invalidate(stalePromise);
  core.invalidate(freshPromise);
  // Release before re-measure settles: must NOT commit against old-folder or stalePromise.
  core.release({ pageX: 50, pageY: 50 });
  assert.equal(drops.length, 0);

  resolveStale([
    {
      id: 'stale-folder',
      data: 'stale',
      priority: 10,
      rect: { left: 0, top: 40, width: 200, height: 30 },
    },
  ]);
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(drops.length, 0);

  resolveFresh([
    {
      id: 'new-folder',
      data: 'new',
      priority: 10,
      rect: { left: 0, top: 40, width: 200, height: 30 },
    },
  ]);
  await new Promise((r) => setTimeout(r, 0));
  assert.deepEqual(drops, [['note-1', 'new-folder']]);
});

test('createDropCore commits fast release after async measure and respects cancel', async () => {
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

test('a tab gesture commits either a reference or a reorder, never both', async () => {
  const actions = [];
  let state;
  const core = createReorderCore({
    onChange: (next) => {
      state = next;
    },
    onCommit: (id, index) => actions.push(['move', id, index]),
    onDrop: (id) => actions.push(['reference', id]),
  });
  const tab = { pageX: 150, pageY: 20 };
  const composer = { pageX: 85, pageY: 20 };
  const track = {
    axis: 'horizontal',
    rect: { left: 100, top: 10, width: 200, height: 30 },
    slots: [
      { id: 'a', start: 100, size: 100 },
      { id: 'b', start: 200, size: 100 },
    ],
    dropRect: { left: 10, top: 10, width: 80, height: 80 },
  };
  core.start('a', 'Tab A', 0, tab, Promise.resolve(track));
  await Promise.resolve();
  core.move(composer);
  assert.equal(state.overDropTarget, true);
  assert.equal(state.insideTrack, false);
  core.release({ pageX: 290, pageY: 20 });
  assert.deepEqual(actions, [['move', 'a', 2]]);

  const single = { ...track, slots: track.slots.slice(0, 1) };
  for (const action of ['cancel', 'outside', 'drop']) {
    core.start('a', 'Tab A', 0, tab, Promise.resolve(single));
    core.move(composer);
    if (action === 'cancel') core.cancel();
    else core.release(action === 'drop' ? composer : { pageX: 20, pageY: 300 });
    await Promise.resolve();
    assert.equal(state, null);
    assert.equal(actions.length, action === 'drop' ? 2 : 1);
  }
  assert.deepEqual(actions[1], ['reference', 'a']);
});

test('reorderShifts closes the strip up behind the carried slot and keeps it inside', () => {
  const slots = [
    { id: 'a', start: 0, size: 100 },
    { id: 'b', start: 104, size: 60 },
    { id: 'c', start: 168, size: 80 },
  ];
  assert.deepEqual(
    [...reorderShifts(slots, 'a', 3)],
    [
      ['b', -104],
      ['c', -104],
      ['a', 148],
    ],
  );
  assert.deepEqual(
    [...reorderShifts(slots, 'c', 0)],
    [
      ['c', -168],
      ['a', 84],
      ['b', 84],
    ],
  );
  assert.equal(carriedIndex(slots, 'a', 30), 1);
  assert.equal(carriedIndex(slots, 'a', 40), 2);
  assert.equal(carriedIndex(slots, 'a', 148), 3);
  assert.equal(carriedIndex(slots, 'c', -20), 3);
  assert.equal(carriedIndex(slots, 'c', -40), 1);
  assert.equal(reorderShifts(slots, 'a', 1, 30).get('a'), 30);
  assert.equal(reorderShifts(slots, 'a', 3, 900).get('a'), 148);
  assert.equal(reorderShifts(slots, 'a', 0, -40).get('a'), 0);
});

test('createReorderCore commits after async track measure and invalidates on scroll', async () => {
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

  // Invalidation after horizontal scroll replaces stale slot coordinates before release commits.
  core.start(
    'a',
    'Tab A',
    0,
    { pageX: 100, pageY: 20 },
    Promise.resolve({
      axis: 'horizontal',
      rect: { left: 100, top: 10, width: 300, height: 30 },
      slots: [
        { id: 'a', start: 100, size: 90 },
        { id: 'b', start: 194, size: 90 },
        { id: 'c', start: 288, size: 90 },
      ],
    }),
  );
  await new Promise((r) => setTimeout(r, 0));
  let resolveScrolled;
  core.invalidate(
    new Promise((resolve) => {
      resolveScrolled = resolve;
    }),
  );
  core.release({ pageX: 140, pageY: 20 });
  assert.equal(commits.length, 1);
  // After scrolling left by 100px, pageX=140 now lands after slot b (index 2).
  resolveScrolled({
    axis: 'horizontal',
    rect: { left: 0, top: 10, width: 300, height: 30 },
    slots: [
      { id: 'a', start: 0, size: 90 },
      { id: 'b', start: 94, size: 90 },
      { id: 'c', start: 188, size: 90 },
    ],
  });
  await new Promise((r) => setTimeout(r, 0));
  assert.deepEqual(commits, [
    ['a', 3],
    ['a', 2],
  ]);
});
