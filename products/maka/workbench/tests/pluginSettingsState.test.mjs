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
import { drainCleanups } from './settingsTestHost.mjs';

const { createPluginSettings } = await import('../app/pluginSettingsState.ts');

function makeOperations() {
  const s = globalThis.__makaTestNsh.signal;
  const error = s('');
  return {
    error,
    notice: s(''),
    busy: s(false),
    pendingKnown: s(true),
    pending: s([]),
    report(reason) {
      error.set(String(reason));
    },
    whenIdle() {
      return Promise.resolve();
    },
    run(_label, fn) {
      return Promise.resolve().then(fn);
    },
  };
}

function makeInstance() {
  return {
    instance: ['demo'],
    path: ['demo'],
    package: { id: 'acme.demo', revision: 'sha256-demo' },
    version: null,
    usePackage: 'host',
    structural: false,
    disabled: false,
    parentDisabled: false,
    removable: false,
    presentation: { displayName: 'Demo plugin', description: 'Demo description' },
    desktopCapabilities: [],
  };
}

function makeFieldPage(source, value) {
  return {
    source,
    instance: ['demo'],
    path: [],
    fields: [
      {
        key: 'mode',
        label: 'Mode',
        kind: 'text',
        editable: true,
        nullable: false,
        required: false,
        options: [],
        value: { kind: 'text', text: value },
      },
    ],
    next: null,
  };
}

async function flush() {
  for (let i = 0; i < 6; i++) await Promise.resolve();
}

test('createPluginSettings refresh keeps cached inventory while reload failure clears stale detailFields', async () => {
  const s = globalThis.__makaTestNsh.signal;
  const active = s(true);
  const operations = makeOperations();
  const instance = makeInstance();

  let revision = 1;
  let failReadSettings = false;
  let holdInstances = false;
  let releaseInstances = null;

  const host = {
    async query(service, method) {
      assert.equal(service, 'management');
      if (method === 'instances') {
        if (holdInstances) {
          await new Promise((resolve) => {
            releaseInstances = resolve;
          });
        }
        return {
          source: { deployment: 'dep-1', revision },
          instances: [instance],
          next: null,
        };
      }
      if (method === 'readSettings') {
        if (failReadSettings) throw new Error('settings read failed');
        return makeFieldPage({ deployment: 'dep-1', revision }, 'v' + revision);
      }
      throw new Error('unexpected query ' + service + '.' + method);
    },
  };

  const runtime = {
    contributions: () => [],
    root: () => null,
    source: () => ({ deployment: 'dep-1', revision }),
  };
  const context = {
    services: { management: [{}] },
    operations: {
      pending: async () => [],
      recover: async () => ({ receipt: { kind: 'missing' } }),
    },
  };

  const owner = createPluginSettings(host, operations, active, runtime, context);
  try {
    owner.activate();
    await flush();
    assert.equal(owner.inventory()?.source.revision, 1);

    revision = 2;
    holdInstances = true;
    owner.refresh();
    assert.equal(owner.loading(), true);
    assert.equal(owner.inventory()?.source.revision, 1);
    holdInstances = false;
    releaseInstances();
    await flush();
    assert.equal(owner.inventory()?.source.revision, 2);

    owner.open({ request: owner.action(), instance: instance.instance });
    await flush();
    assert.equal(owner.detailFields()?.kind, 'group');
    assert.equal(owner.action().revision, 2);

    revision = 3;
    failReadSettings = true;
    owner.reload(owner.action());
    await flush();
    assert.equal(owner.inventory()?.source.revision, 3);
    assert.equal(owner.detailFields(), null);
    assert.equal(owner.action().revision, 3);
    assert.match(operations.error(), /settings read failed/);
  } finally {
    drainCleanups();
  }
});

test('createPluginSettings reset clears cached inventory and detailFields when visible', async () => {
  const s = globalThis.__makaTestNsh.signal;
  const active = s(true);
  const operations = makeOperations();
  const instance = makeInstance();

  let failInstances = false;
  const host = {
    async query(service, method) {
      assert.equal(service, 'management');
      if (method === 'instances') {
        if (failInstances) throw new Error('inventory reload failed');
        return {
          source: { deployment: 'dep-1', revision: 1 },
          instances: [instance],
          next: null,
        };
      }
      if (method === 'readSettings') {
        return makeFieldPage({ deployment: 'dep-1', revision: 1 }, 'v1');
      }
      throw new Error('unexpected query ' + service + '.' + method);
    },
  };

  const runtime = {
    contributions: () => [],
    root: () => null,
    source: () => ({ deployment: 'dep-1', revision: 1 }),
  };
  const context = {
    services: { management: [{}] },
    operations: {
      pending: async () => [],
      recover: async () => ({ receipt: { kind: 'missing' } }),
    },
  };

  const owner = createPluginSettings(host, operations, active, runtime, context);
  try {
    owner.activate();
    await flush();
    owner.open({ request: owner.action(), instance: instance.instance });
    await flush();
    assert.equal(owner.inventory()?.source.revision, 1);
    assert.equal(owner.detailFields()?.kind, 'group');

    failInstances = true;
    owner.reset();
    assert.equal(owner.inventory(), null);
    assert.equal(owner.detailFields(), null);
    await flush();
    assert.equal(owner.inventory(), null);
    assert.equal(owner.detailFields(), null);
    assert.match(operations.error(), /inventory reload failed/);
  } finally {
    drainCleanups();
  }
});

test('createPluginSettings tracks installed pure room space packages from management.roomSpaces', async () => {
  const s = globalThis.__makaTestNsh.signal;
  const active = s(true);
  const operations = makeOperations();
  const instance = makeInstance();

  const host = {
    async query(service, method) {
      assert.equal(service, 'management');
      if (method === 'instances') {
        return {
          source: { deployment: 'dep-1', revision: 1 },
          instances: [instance],
          next: null,
        };
      }
      if (method === 'roomSpaces') {
        return {
          source: { stateDomain: 'root-1', deployment: 'dep-1', revision: 1 },
          packages: [
            {
              package: { id: 'm4n5ter.room-poker', revision: 'sha256:abc' },
              version: '0.1.0',
              presentation: { displayName: 'Texas Holdem', description: '', localizations: {} },
              spaces: [
                {
                  id: 'poker',
                  displayName: 'Texas Holdem',
                  description: '',
                  defaultCompanionSpaces: ['maka.room.chat'],
                  capabilities: ['reliable', 'datagram'],
                },
              ],
            },
          ],
        };
      }
      throw new Error('unexpected query ' + service + '.' + method);
    },
  };

  const runtime = {
    contributions: () => [],
    root: () => null,
    source: () => ({ deployment: 'dep-1', revision: 1 }),
  };
  const context = {
    services: { management: [{}] },
    operations: {
      pending: async () => [],
      recover: async () => ({ receipt: { kind: 'missing' } }),
    },
  };

  const owner = createPluginSettings(host, operations, active, runtime, context);
  try {
    owner.activate();
    await flush();
    const installed = owner.installedRoomPackage('M4n5ter/maka-room-poker', 'm4n5ter.room-poker');
    assert.deepEqual(installed, { packageId: 'm4n5ter.room-poker', version: '0.1.0' });
    assert.equal(owner.installedRoomPackage('M4n5ter/other', 'm4n5ter.other'), null);
  } finally {
    drainCleanups();
  }
});
