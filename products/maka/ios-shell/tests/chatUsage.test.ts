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
import { setImmediate } from 'node:timers/promises';
import { createUsageHosts } from '../app/state/usageHosts.ts';
import {
  createUsageLimitsSubscription,
  type UsageObservation,
} from '../../workbench/app/usageLimitsReading.ts';

test('chats share in-flight and fresh usage only within a host generation; focus retains the original expiry', async (t) => {
  t.mock.timers.enable({ apis: ['Date', 'setTimeout'], now: 1000 });
  const calls: string[] = [];
  const hosts = createUsageHosts(
    async <T>(
      _endpoint: string,
      method: string,
      input: Record<string, unknown>,
      root: string,
      generation?: number,
    ) => {
      calls.push([root, generation, method].join(':'));
      if (method === 'connection')
        return {
          kind: 'ready',
          enabled: true,
          name: root,
          target: { connectionId: input.connectionId, revision: 1 },
        } as T;
      return {
        kind: 'ready',
        limits: [{ kind: 'balance', amount: calls.length }],
      } as T;
    },
  );
  const target = { kind: 'connection', connectionId: 'same-id' } as const;
  function open(root: string, generation: number) {
    const readings: (UsageObservation | null)[] = [];
    const subscription = createUsageLimitsSubscription(hosts.get(root, generation), (next) =>
      readings.push(next),
    );
    t.after(subscription.dispose);
    subscription.sync(target, true);
    return { readings, subscription };
  }
  const chat = open('a', 1);
  const side = open('a', 1);
  await setImmediate();
  assert.deepEqual(calls, ['a:1:connection', 'a:1:connectionUsageLimits']);
  assert.equal(side.readings.at(-1)?.sourceName, 'a');
  side.subscription.dispose();
  assert.equal(chat.readings.at(-1)?.sourceName, 'a');
  const beforePause = chat.readings.length;
  chat.subscription.sync(target, false);
  t.mock.timers.tick(45000);
  chat.subscription.sync(target, true);
  assert.ok(chat.readings.slice(beforePause).every((reading) => reading?.sourceName === 'a'));
  const sibling = open('a', 1);
  assert.equal(sibling.readings.at(-1)?.sourceName, 'a');
  t.mock.timers.tick(14999);
  assert.equal(calls.length, 2);
  t.mock.timers.tick(1);
  await setImmediate();
  assert.equal(calls.at(-1), 'a:1:connectionUsageLimits');
  assert.equal(calls.length, 3);

  const other = open('b', 1);
  const reconnect = open('a', 2);
  assert.equal(other.readings.at(-1), null);
  assert.equal(reconnect.readings.at(-1), null);
  await setImmediate();
  assert.equal(other.readings.at(-1)?.sourceName, 'b');
  assert.ok(calls.includes('a:2:connectionUsageLimits'));
  reconnect.subscription.sync({ kind: 'external', runtime: 'codex' }, false);
  assert.equal(reconnect.readings.at(-1), null);
  reconnect.subscription.sync({ kind: 'external', runtime: 'codex' }, true);
  await setImmediate();
  assert.equal(reconnect.readings.at(-1)?.sourceName, 'Codex');
  assert.equal(calls.at(-1), 'a:2:externalUsageLimits');
});

test('a late external reading cannot replace the cache after reconnect', async (t) => {
  const old = Promise.withResolvers<number>();
  const hosts = createUsageHosts(
    async <T>(
      _endpoint: string,
      _method: string,
      _input: object,
      _root: string,
      generation?: number,
    ) => {
      const amount = generation === 1 ? await old.promise : 20;
      return { kind: 'ready', limits: [{ kind: 'balance', amount }] } as T;
    },
  );
  const target = { kind: 'external', runtime: 'codex' } as const;
  const readings: number[] = [];
  function open(generation: number) {
    const subscription = createUsageLimitsSubscription(hosts.get('a', generation), (next) => {
      const result = next?.reading.result;
      if (result?.kind !== 'ready') return;
      const limit = result.limits[0];
      if (limit.kind === 'balance') readings.push(limit.amount);
    });
    t.after(subscription.dispose);
    subscription.sync(target, true);
    return subscription;
  }
  open(1).dispose();
  hosts.prune({});
  open(2);
  await setImmediate();
  old.resolve(10);
  await setImmediate();
  open(2);
  assert.deepEqual(readings, [20, 20]);
});
