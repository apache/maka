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
import type { SettingsNetworkSnapshot } from '../../../../packages/plugin-sdk/src/generated/runtime';
import { networkChange } from '../app/state/settings/network.ts';

function snapshot(authEnabled: boolean): SettingsNetworkSnapshot {
  return {
    revision: 7,
    rootId: 'test',
    rootPath: '/test',
    proxy: {
      enabled: true,
      protocol: 'https',
      host: 'proxy.example',
      port: 8080,
      authEnabled,
      username: 'alice',
      bypassList: ['localhost'],
      autoBypassDomains: [],
    },
    credential: {
      locator: { scope: 'network_proxy', kind: 'password' },
      configured: authEnabled,
      credentialId: authEnabled ? 'test' : null,
      revision: authEnabled ? 1 : null,
      updatedAt: authEnabled ? 100 : null,
    },
  };
}

test('disabling ignores an invalid port or unfinished authentication without changing the draft', () => {
  const original = snapshot(false);
  for (const [port, authEnabled, error] of [
    ['65536', false, 'Enter a proxy host and a port from 1 to 65535.'],
    ['8080', true, 'Enter a proxy password.'],
  ] as const) {
    const draft = {
      proxy: { ...original.proxy, authEnabled },
      port,
      bypass: 'localhost',
      password: '',
    };
    assert.equal(networkChange(original, draft, 'expanded'), error);
    draft.proxy.enabled = false;
    assert.deepEqual(networkChange(original, draft, 'collapsed'), {
      networkProxy: { ...original.proxy, enabled: false },
      credential: 'delete',
    });
    draft.proxy.enabled = true;
    assert.equal(networkChange(original, draft, 'expanded'), error);
  }
});

test('disabling preserves the stored target and secret unless authentication was explicitly turned off', () => {
  const original = snapshot(true);
  const draft = {
    proxy: { ...original.proxy, host: 'new.example', username: 'bob' },
    port: '8181',
    bypass: 'new.example',
    password: 'replacement',
  };
  assert.equal(
    networkChange(original, { ...draft, password: '' }, 'expanded'),
    'The proxy address or username changed. Enter the password again or turn off proxy authentication.',
  );
  assert.deepEqual(networkChange(original, draft, 'expanded'), {
    networkProxy: { ...draft.proxy, port: 8181, bypassList: ['new.example'] },
    credential: 'replace',
    secret: 'replacement',
  });
  draft.proxy.enabled = false;
  assert.deepEqual(networkChange(original, draft, 'collapsed'), {
    networkProxy: { ...original.proxy, enabled: false },
    credential: 'keep',
  });
  draft.proxy.authEnabled = false;
  assert.deepEqual(networkChange(original, draft, 'collapsed'), {
    networkProxy: { ...original.proxy, enabled: false, authEnabled: false },
    credential: 'delete',
  });
});

test('collapsing an already disabled proxy has no pending write and preserves the draft for reopening', () => {
  const original = snapshot(true);
  original.proxy.enabled = false;
  const draft = {
    proxy: { ...original.proxy, host: 'draft.example' },
    port: '9000',
    bypass: 'draft.example',
    password: 'replacement',
  };
  assert.equal(networkChange(original, draft, 'collapsed'), null);
  draft.proxy.enabled = true;
  assert.deepEqual(networkChange(original, draft, 'expanded'), {
    networkProxy: { ...draft.proxy, port: 9000, bypassList: ['draft.example'] },
    credential: 'replace',
    secret: 'replacement',
  });
  draft.proxy.enabled = false;
  draft.proxy.authEnabled = false;
  assert.deepEqual(networkChange(original, draft, 'collapsed'), {
    networkProxy: { ...original.proxy, authEnabled: false },
    credential: 'delete',
  });
});
