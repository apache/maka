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
  BOOT_REVEAL_TIMEOUT_MS,
  createBootRevealCore,
  isWorkbenchBootReady,
  setWorkbenchBootReady,
  subscribeWorkbenchBootReady,
} from '../app/bootRevealCore.ts';

function fakeTimers() {
  let nextId = 1;
  const active = new Map();
  return {
    timers: {
      setTimeout(fn, ms) {
        const id = nextId++;
        active.set(id, { fn, ms });
        return id;
      },
      clearTimeout(handle) {
        active.delete(handle);
      },
    },
    pendingCount: () => active.size,
    fireAll() {
      for (const [id, entry] of [...active]) {
        active.delete(id);
        entry.fn();
      }
    },
  };
}

test('stays covered while not ready and before hard timeout', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const reveals = [];
  const core = createBootRevealCore({
    onReveal: (reason) => reveals.push(reason),
  });

  core.update({ workbenchReady: false, bootError: false });
  assert.deepEqual(core.state(), { revealed: false, reason: null });
  assert.deepEqual(reveals, []);

  t.mock.timers.tick(BOOT_REVEAL_TIMEOUT_MS - 1);
  assert.deepEqual(core.state(), { revealed: false, reason: null });
  assert.deepEqual(reveals, []);

  core.dispose();
});

test('releases immediately when workbench becomes ready and cancels timeout', () => {
  const { timers, pendingCount, fireAll } = fakeTimers();
  const reveals = [];
  const core = createBootRevealCore({
    timers,
    onReveal: (reason) => reveals.push(reason),
  });

  assert.equal(pendingCount(), 1);
  core.update({ workbenchReady: true, bootError: false });

  assert.deepEqual(core.state(), { revealed: true, reason: 'ready' });
  assert.deepEqual(reveals, ['ready']);
  assert.equal(pendingCount(), 0, 'hard timeout timer must be cleared once revealed');

  fireAll();
  assert.deepEqual(reveals, ['ready']);
});

test('releases on hard timeout when workbench never reports ready', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const reveals = [];
  const core = createBootRevealCore({
    onReveal: (reason) => reveals.push(reason),
  });

  t.mock.timers.tick(BOOT_REVEAL_TIMEOUT_MS);
  assert.deepEqual(core.state(), { revealed: true, reason: 'timeout' });
  assert.deepEqual(reveals, ['timeout']);

  core.update({ workbenchReady: true, bootError: false });
  assert.deepEqual(reveals, ['timeout']);
});

test('releases immediately on startup error even before ready or timeout', () => {
  const { timers, pendingCount } = fakeTimers();
  const reveals = [];
  const core = createBootRevealCore({
    timers,
    onReveal: (reason) => reveals.push(reason),
  });

  core.update({ workbenchReady: false, bootError: true });
  assert.deepEqual(core.state(), { revealed: true, reason: 'error' });
  assert.deepEqual(reveals, ['error']);
  assert.equal(pendingCount(), 0);
});

test('error takes precedence when both bootError and workbenchReady are true', () => {
  const { timers } = fakeTimers();
  const reveals = [];
  const core = createBootRevealCore({
    timers,
    onReveal: (reason) => reveals.push(reason),
  });

  core.update({ workbenchReady: true, bootError: true });
  assert.deepEqual(core.state(), { revealed: true, reason: 'error' });
  assert.deepEqual(reveals, ['error']);
});

test('dispose clears pending timer and prevents any future reveal', () => {
  const { timers, pendingCount, fireAll } = fakeTimers();
  const reveals = [];
  const core = createBootRevealCore({
    timers,
    onReveal: (reason) => reveals.push(reason),
  });

  assert.equal(pendingCount(), 1);
  core.dispose();
  assert.equal(pendingCount(), 0, 'dispose must clear the hard-timeout timer');

  fireAll();
  core.update({ workbenchReady: true, bootError: false });
  core.update({ workbenchReady: false, bootError: true });
  assert.deepEqual(core.state(), { revealed: false, reason: null });
  assert.deepEqual(reveals, []);
});

test('does not fire onReveal more than once across repeated updates', () => {
  const { timers, fireAll } = fakeTimers();
  const reveals = [];
  const core = createBootRevealCore({
    timers,
    onReveal: (reason) => reveals.push(reason),
  });

  core.update({ workbenchReady: true, bootError: false });
  core.update({ workbenchReady: true, bootError: false });
  core.update({ workbenchReady: false, bootError: true });
  fireAll();

  assert.deepEqual(reveals, ['ready']);
});

test('non-positive timeoutMs reveals immediately without leaking a timer', () => {
  const { timers, pendingCount } = fakeTimers();
  const reveals = [];
  const core = createBootRevealCore({
    timeoutMs: 0,
    timers,
    onReveal: (reason) => reveals.push(reason),
  });

  assert.equal(pendingCount(), 0);
  assert.deepEqual(core.state(), { revealed: true, reason: 'timeout' });
  assert.deepEqual(reveals, ['timeout']);
});

test('shared boot readiness channel notifies subscribers and deduplicates updates', () => {
  setWorkbenchBootReady(false);
  assert.equal(isWorkbenchBootReady(), false);

  const seen = [];
  const unsubscribe = subscribeWorkbenchBootReady((ready) => seen.push(ready));

  setWorkbenchBootReady(false);
  setWorkbenchBootReady(true);
  setWorkbenchBootReady(true);
  assert.equal(isWorkbenchBootReady(), true);
  assert.deepEqual(seen, [true]);

  unsubscribe();
  setWorkbenchBootReady(false);
  assert.equal(isWorkbenchBootReady(), false);
  assert.deepEqual(seen, [true]);
});
