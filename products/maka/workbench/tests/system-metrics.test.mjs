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
  createPluginRegistryHarness,
  makeCatalog,
  makePluginInstance,
} from './helpers/plugin-harness.mjs';

const SNAPSHOT_PAYLOAD = {
  supported: true,
  platform: 'macos',
  cpu: { user: 100, system: 40, idle: 860, nice: 0, tickWrapBits: 32 },
  memory: {
    totalBytes: 16 * 1024 ** 3,
    usedBytes: 8 * 1024 ** 3,
    activeBytes: 6 * 1024 ** 3,
    internalBytes: 5 * 1024 ** 3,
    purgeableBytes: 1 * 1024 ** 3,
    wiredBytes: 2 * 1024 ** 3,
    compressedBytes: 2 * 1024 ** 3,
    pageSizeBytes: 16384,
  },
  disk: {
    mountPath: '/System/Volumes/Data',
    totalBytes: 500 * 1024 ** 3,
    availableBytes: 200 * 1024 ** 3,
    usedBytes: 300 * 1024 ** 3,
  },
  battery: {
    percent: 84,
    currentCapacity: 84,
    maxCapacity: 100,
    isCharging: false,
    isCharged: false,
    powerSource: 'battery',
    timeToEmptyMinutes: 240,
    timeToFullMinutes: null,
  },
};

async function setup(t, { shellAvailable = true } = {}) {
  const { plugins, fixture, activateEntry } = await createPluginRegistryHarness(t, {
    prefix: 'metrics',
    shellAvailable,
    initialCatalog: makeCatalog(1, [
      makePluginInstance({
        name: 'demo',
        packageId: 'demo.metrics',
        revisionChar: 'c',
        title: 'Metrics',
      }),
    ]),
    onShellCall: (name) => (name === 'systemMetrics.snapshot' ? SNAPSHOT_PAYLOAD : null),
  });
  const [entry] = plugins.entries();
  await activateEntry(entry);
  return { ctx: fixture.contexts.get('demo.metrics'), fixture };
}

test('systemMetrics.snapshot delegates to host call when desktop shell is available', async (t) => {
  const { ctx, fixture } = await setup(t, { shellAvailable: true });
  assert.equal('systemMetrics' in ctx, false);
  assert.ok(ctx.desktop?.systemMetrics);
  const snap = await ctx.desktop.systemMetrics.snapshot();
  assert.deepEqual(snap, SNAPSHOT_PAYLOAD);
  assert.deepEqual(fixture.calls, [{ name: 'systemMetrics.snapshot', data: undefined }]);
});

test('systemMetrics.snapshot returns unsupported shape when desktop shell is unavailable', async (t) => {
  const { ctx, fixture } = await setup(t, { shellAvailable: false });
  const snap = await ctx.desktop.systemMetrics.snapshot();
  assert.deepEqual(snap, {
    supported: false,
    platform: 'unsupported',
    cpu: null,
    memory: null,
    disk: null,
    battery: null,
  });
  assert.equal(fixture.calls.length, 0);
});
