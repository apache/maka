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

const hostBundle = await import('../../../../plugins/shared/holdDictationBridgeCore.ts');
const settingsBundle = await import(
  '../../../../plugins/shared/holdDictationBridgeCore.ts?bundle=settings'
);

test('holdDictationWindowContext is shared across independent bundles on the same context factory', () => {
  assert.notEqual(
    hostBundle.resolveSharedHoldDictationWindowContext,
    settingsBundle.resolveSharedHoldDictationWindowContext,
  );
  const globals = {};
  const sharedFactory = () => {};
  const isolatedFactory = () => {};

  const hostCtx = hostBundle.resolveSharedHoldDictationWindowContext(
    globals,
    sharedFactory,
    () => ({
      id: 'window-ctx-1',
      defaultValue: 'main',
    }),
  );
  const settingsCtx = settingsBundle.resolveSharedHoldDictationWindowContext(
    globals,
    sharedFactory,
    () => ({
      id: 'window-ctx-2',
      defaultValue: 'main',
    }),
  );
  const otherRuntimeCtx = settingsBundle.resolveSharedHoldDictationWindowContext(
    globals,
    isolatedFactory,
    () => ({
      id: 'window-ctx-3',
      defaultValue: 'main',
    }),
  );

  assert.strictEqual(settingsCtx, hostCtx);
  assert.notStrictEqual(otherRuntimeCtx, hostCtx);
});

test('loading a secondary bundle fallback never overwrites the authoritative host dictation bridge', () => {
  const globals = {};
  const sharedFactory = () => {};
  const hostRegistry = hostBundle.resolveHoldDictationBridgeRegistry(globals, sharedFactory);
  const settingsRegistry = settingsBundle.resolveHoldDictationBridgeRegistry(
    globals,
    sharedFactory,
  );

  assert.strictEqual(settingsRegistry, hostRegistry);

  const hostBridge = { name: 'host-quick-launcher-aware' };
  const settingsFallback = { name: 'settings-bundle-fallback' };
  const laterFallback = { name: 'third-bundle-fallback' };

  let notifications = 0;
  const unsub = hostRegistry.subscribe(() => {
    notifications += 1;
  });

  // Host registers authoritative bridge first (as in Bootstrap.tsx).
  const disposeHost = hostRegistry.registerHost(hostBridge);
  assert.strictEqual(hostRegistry.current(), hostBridge);
  assert.strictEqual(settingsRegistry.current(), hostBridge);
  assert.equal(notifications, 1);

  // Secondary plugin bundle loads and calls registerFallback -> must NOT overwrite active host bridge.
  assert.equal(settingsRegistry.registerFallback(settingsFallback), true);
  assert.strictEqual(hostRegistry.current(), hostBridge);
  assert.strictEqual(settingsRegistry.current(), hostBridge);
  assert.equal(notifications, 1);

  // Third bundle fallback also must not replace existing fallback.
  assert.equal(settingsRegistry.registerFallback(laterFallback), false);
  assert.strictEqual(hostRegistry.current(), hostBridge);

  // Disposing host bridge cleanly restores fallback (and double-dispose is idempotent).
  disposeHost();
  assert.strictEqual(hostRegistry.current(), settingsFallback);
  assert.equal(notifications, 2);
  disposeHost();
  assert.equal(notifications, 2);

  unsub();
});
