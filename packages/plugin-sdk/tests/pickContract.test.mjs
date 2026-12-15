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
import { pickContract } from '../src/contract-subset.ts';
import { contracts } from '../src/contracts.ts';

test('pickContract narrows a large platform contract to only the selected methods', () => {
  const fullBytes = JSON.stringify(contracts.agent).length;
  const subset = pickContract(contracts.agent, ['watch', 'sessionRead']);
  const subsetBytes = JSON.stringify(subset).length;

  assert.equal(subset.name, contracts.agent.name);
  assert.equal(subset.version, contracts.agent.version);
  assert.equal(subset.transport, contracts.agent.transport);
  assert.equal(subset.interface.kind, 'service');
  assert.deepEqual(Object.keys(subset.interface.methods).sort(), ['sessionRead', 'watch']);
  assert.deepEqual(subset.interface.methods.watch, contracts.agent.interface.methods.watch);
  assert.ok(
    subsetBytes < fullBytes / 10,
    `expected subset (${subsetBytes}B) to be < 10% of full contract (${fullBytes}B)`,
  );
});

test('pickContract preserves __proto__ when declared as an own method key', () => {
  const method = {
    mode: 'query',
    input: { type: 'object' },
    output: { type: 'object' },
    resources: {},
  };
  const custom = {
    name: 'example.Proto',
    version: 1,
    transport: 'remote',
    interface: {
      kind: 'service',
      methods: Object.fromEntries([
        ['__proto__', method],
        ['ping', method],
      ]),
    },
  };
  const subset = pickContract(custom, ['__proto__']);
  assert.equal(Object.hasOwn(subset.interface.methods, '__proto__'), true);
  assert.deepEqual(Object.keys(subset.interface.methods), ['__proto__']);
  assert.equal(
    JSON.stringify(subset.interface.methods),
    JSON.stringify(Object.fromEntries([['__proto__', method]])),
  );
});

test('pickContract rejects empty method lists, unknown names, and prototype keys', () => {
  assert.throws(() => pickContract(contracts.agent, []), /at least one method/);
  assert.throws(() => pickContract(contracts.agent, ['doesNotExist']), /does not declare method/);
  assert.throws(() => pickContract(contracts.agent, ['toString']), /does not declare method/);
});

test('pickContract narrows workspaceDecisionsApi to status-only or runtime evaluate methods', () => {
  const statusOnly = pickContract(contracts.workspaceDecisionsApi, ['status']);
  const runtime = pickContract(contracts.workspaceDecisionsApi, ['status', 'evaluate']);
  assert.deepEqual(Object.keys(statusOnly.interface.methods), ['status']);
  assert.deepEqual(Object.keys(runtime.interface.methods).sort(), ['evaluate', 'status']);
  for (const adminMethod of ['snapshot', 'save', 'credential']) {
    assert.equal(adminMethod in statusOnly.interface.methods, false);
    assert.equal(adminMethod in runtime.interface.methods, false);
  }
});
