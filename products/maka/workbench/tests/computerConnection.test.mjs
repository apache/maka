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
