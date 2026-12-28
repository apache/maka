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
import type { AgentObservation } from '../app/bridge';
import { currentObservation, templateDelivery } from '../app/state/chatObservation.ts';

const idle = { through: 10, session: { archived: false } } as AgentObservation;

test('pinned template sends need an idle observation from the connected generation', () => {
  const previous = { generation: 1, value: idle };
  assert.equal(templateDelivery('bakaPin', currentObservation(null, 1)), null);
  assert.equal(templateDelivery('bakaPin', currentObservation(previous, undefined)), null);
  assert.equal(templateDelivery('bakaPin', currentObservation(previous, 2)), null);

  const current = { generation: 2, value: idle };
  const oldTip = { generation: 1, through: 20 };
  const observed = currentObservation(current, 2, oldTip);
  assert.equal(templateDelivery('bakaPin', observed), 'queue');
  assert.equal(templateDelivery('picker', observed), 'steer');
});

test('a pinned template menu loses its send action as soon as watch advances past idle', () => {
  const tip = { generation: 1, through: 11 };
  const delivery = (value: AgentObservation) =>
    templateDelivery('bakaPin', currentObservation({ generation: 1, value }, 1, tip));

  assert.equal(delivery(idle), null);
  const running = {
    ...idle,
    through: 11,
    run: { runId: 'r', turnId: 't', backend: 'model', state: 'running' },
  } as const;
  assert.equal(delivery(running), null);
  assert.equal(templateDelivery('picker', running), 'steer');
  assert.equal(delivery({ ...idle, through: 12 }), 'queue');
});
