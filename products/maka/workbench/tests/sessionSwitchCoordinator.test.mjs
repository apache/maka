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
import { createSessionSwitchCoordinator } from '../../../../plugins/agent/conversations/ui/sessionSwitchCoordinator.ts';

function deferred() {
  let resolve;
  const promise = new Promise((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

test('preemption invalidates earlier runs and holds active until all overlapping runs settle', async () => {
  const transitions = [];
  const coordinator = createSessionSwitchCoordinator({
    onActiveChange: (active) => transitions.push(active),
  });

  const firstGate = deferred();
  const secondGate = deferred();
  const first = coordinator.runTarget('B', async (current) => {
    await firstGate.promise;
    return current();
  });
  assert.equal(coordinator.active(), true);
  assert.equal(coordinator.targetId(), 'B');

  const second = coordinator.runTarget('C', async (current) => {
    await secondGate.promise;
    return current();
  });
  assert.equal(coordinator.targetId(), 'C');

  secondGate.resolve();
  assert.equal(await second, true);
  assert.equal(coordinator.active(), true);
  assert.equal(coordinator.targetId(), null);

  firstGate.resolve();
  assert.equal(await first, false);
  assert.equal(coordinator.active(), false);
  assert.deepEqual(transitions, [true, false]);
});

test('same-target runTarget starts a fresh run and advances sequence instead of reusing stale promises', async () => {
  const coordinator = createSessionSwitchCoordinator();
  const firstGate = deferred();
  const secondGate = deferred();
  let starts = 0;

  const first = coordinator.runTarget('B', async (current) => {
    starts += 1;
    await firstGate.promise;
    return current();
  });
  const firstSeq = coordinator.sequence();

  const second = coordinator.runTarget('B', async (current) => {
    starts += 1;
    await secondGate.promise;
    return current();
  });

  assert.equal(starts, 2);
  assert.notEqual(second, first);
  assert.notEqual(coordinator.sequence(), firstSeq);

  firstGate.resolve();
  secondGate.resolve();
  assert.equal(await first, false);
  assert.equal(await second, true);
  assert.equal(coordinator.active(), false);
});

test('non-target run clears targetId and invokes onPreempt synchronously', async () => {
  let preempts = 0;
  const coordinator = createSessionSwitchCoordinator({
    onPreempt: () => {
      preempts += 1;
    },
  });

  const targetGate = deferred();
  const sideGate = deferred();
  const targetRun = coordinator.runTarget('B', async (current) => {
    await targetGate.promise;
    return current();
  });
  assert.equal(coordinator.targetId(), 'B');

  const sideRun = coordinator.run(async (current) => {
    await sideGate.promise;
    return current();
  });
  assert.equal(coordinator.targetId(), null);
  assert.equal(preempts, 2);

  targetGate.resolve();
  sideGate.resolve();
  assert.equal(await targetRun, false);
  assert.equal(await sideRun, true);
  assert.equal(coordinator.active(), false);
});

test('rejected run still clears targetId and resets active state', async () => {
  const transitions = [];
  const coordinator = createSessionSwitchCoordinator({
    onActiveChange: (active) => transitions.push(active),
  });

  await assert.rejects(
    coordinator.runTarget('B', async () => {
      throw new Error('boom');
    }),
    /boom/,
  );

  assert.equal(coordinator.active(), false);
  assert.equal(coordinator.targetId(), null);
  assert.deepEqual(transitions, [true, false]);
});
