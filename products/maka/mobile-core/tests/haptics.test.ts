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
import { createHapticFeedback } from '../app/state/haptics.ts';
import { pendingModelSelection, type ModelSelectionResult } from '../app/state/modelSelection.ts';

test('send and side-question waiters proceed when observation confirms the existing selection', async () => {
  const { promise, resolve } = Promise.withResolvers<ModelSelectionResult>();
  const pending = pendingModelSelection(1, promise);
  resolve('unchanged');
  assert.equal(await pending.done, true);
  assert.equal(await pendingModelSelection(1, Promise.resolve('failed')).done, false);
  assert.equal(await pendingModelSelection(1, Promise.resolve('changed')).done, true);
});

function recordFeedback(enabled: () => boolean | undefined) {
  const events: string[] = [];
  const feedback = createHapticFeedback(enabled, {
    selection: () => events.push('selection'),
    impact: (style) => events.push('impact:' + style),
    notification: (kind) => events.push('notification:' + kind),
  });
  return { events, ...feedback };
}

test('a drag ticks once per new stop, not again on release or reselection', () => {
  const { events, hapticSelection } = recordFeedback(() => true);
  assert.deepEqual(events, []);
  hapticSelection(null, null);
  hapticSelection(null, 'low');
  hapticSelection('low', 'low');
  hapticSelection('low', 'low');
  assert.deepEqual(events, ['selection']);

  hapticSelection('low', 'high');
  hapticSelection('high', null);
  hapticSelection(null, null);
  assert.deepEqual(events, ['selection', 'selection', 'selection']);
});

test('preference loading and changes are silent and gate every kind of feedback', () => {
  let enabled: boolean | undefined;
  const { events, hapticSelection, hapticImpact, hapticNotification } = recordFeedback(
    () => enabled,
  );
  const interact = () => {
    hapticSelection(0, 1);
    hapticSelection(1, 1);
    hapticImpact('light');
    hapticNotification('warning');
  };
  interact();
  enabled = true;
  assert.deepEqual(events, []);
  interact();
  assert.deepEqual(events, ['selection', 'impact:light', 'notification:warning']);

  enabled = false;
  interact();
  hapticSelection();
  enabled = true;
  hapticSelection(1, 1);
  assert.deepEqual(events, ['selection', 'impact:light', 'notification:warning']);
  hapticSelection();
  assert.deepEqual(events, ['selection', 'impact:light', 'notification:warning', 'selection']);
});
