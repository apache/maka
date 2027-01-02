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
import { registerHooks } from 'node:module';
import test from 'node:test';
import { defaultConnectionMethod, prepareComputerConnection } from '../app/computerConnection.ts';

test('new connections default to SSH only where supported', () => {
  assert.equal(defaultConnectionMethod(true), 'ssh');
  assert.equal(defaultConnectionMethod(false), 'server');
});

test('SSH submits an alias or login target and preserves the opt-in choice', () => {
  for (const target of [' build-box ', ' dev@box.example ']) {
    for (const copyModelConfig of [false, true]) {
      assert.deepEqual(
        prepareComputerConnection({ method: 'ssh', input: { target, copyModelConfig } }),
        { method: 'ssh', input: { target: target.trim(), copyModelConfig } },
      );
    }
  }
  assert.equal(
    prepareComputerConnection({ method: 'ssh', input: { target: '  ', copyModelConfig: true } }),
    null,
  );
});

test('direct WebSocket connection requires a Root ID, endpoint, and token', () => {
  const server = {
    rootId: ' paired-root ',
    endpoint: ' wss://box.example/ws ',
    bearer: ' fresh-token ',
    name: ' Build box ',
  };
  for (const key of ['rootId', 'endpoint', 'bearer']) {
    assert.equal(
      prepareComputerConnection({ method: 'server', input: { ...server, [key]: ' ' } }),
      null,
    );
  }
  assert.deepEqual(prepareComputerConnection({ method: 'server', input: server }), {
    method: 'server',
    input: {
      rootId: 'paired-root',
      endpoint: 'wss://box.example/ws',
      bearer: 'fresh-token',
      name: 'Build box',
    },
  });
});

test('watchRoots and notifyNetworkChange preserve the ApplicationHost receiver', async () => {
  const registered = [];
  let networkChanges = 0;

  class StrictApplicationHost {
    watchRoots(cb) {
      if (!(this instanceof StrictApplicationHost) || this !== strictHost) {
        throw new TypeError('Illegal invocation');
      }
      registered.push(cb);
    }

    notifyNetworkChange() {
      if (!(this instanceof StrictApplicationHost) || this !== strictHost) {
        throw new TypeError('Illegal invocation');
      }
      networkChanges += 1;
      return Promise.resolve();
    }

    refreshDirectory() {
      if (!(this instanceof StrictApplicationHost) || this !== strictHost) {
        throw new TypeError('Illegal invocation');
      }
      return Promise.resolve();
    }
  }

  const strictHost = new StrictApplicationHost();
  const legacyHost = {
    refreshDirectory() {
      return Promise.resolve();
    },
  };

  let currentHost = strictHost;
  globalThis.__makaRootClientReceiverTest = {
    get host() {
      return currentHost;
    },
  };

  try {
    const strictHooks = registerHooks({
      resolve(specifier, context, nextResolve) {
        if (specifier === 'maka/host') {
          return { url: 'maka-test:///maka-host-strict-receiver', shortCircuit: true };
        }
        return nextResolve(specifier, context);
      },
      load(url, context, nextLoad) {
        if (url === 'maka-test:///maka-host-strict-receiver') {
          return {
            format: 'module',
            shortCircuit: true,
            source: 'export const host = globalThis.__makaRootClientReceiverTest.host;',
          };
        }
        return nextLoad(url, context);
      },
    });
    try {
      const mod = await import('../app/rootClient.ts?receiver=strict');
      let fired = 0;
      mod.watchRoots(() => {
        fired += 1;
      });
      assert.equal(registered.length, 1);
      registered[0](1);
      assert.equal(fired, 1);

      await mod.notifyNetworkChange();
      assert.equal(networkChanges, 1);
    } finally {
      strictHooks.deregister();
    }

    currentHost = legacyHost;
    const legacyHooks = registerHooks({
      resolve(specifier, context, nextResolve) {
        if (specifier === 'maka/host') {
          return { url: 'maka-test:///maka-host-legacy-receiver', shortCircuit: true };
        }
        return nextResolve(specifier, context);
      },
      load(url, context, nextLoad) {
        if (url === 'maka-test:///maka-host-legacy-receiver') {
          return {
            format: 'module',
            shortCircuit: true,
            source: 'export const host = globalThis.__makaRootClientReceiverTest.host;',
          };
        }
        return nextLoad(url, context);
      },
    });
    try {
      const legacyMod = await import('../app/rootClient.ts?receiver=legacy');
      assert.doesNotThrow(() => legacyMod.watchRoots(() => {}));
      await legacyMod.notifyNetworkChange();
    } finally {
      legacyHooks.deregister();
    }
  } finally {
    delete globalThis.__makaRootClientReceiverTest;
  }
});
