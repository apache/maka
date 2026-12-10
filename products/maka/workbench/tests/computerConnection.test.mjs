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
  defaultConnectionMethod,
  prepareComputerConnection,
  sshRuntimeDependency,
} from '../app/computerConnection.ts';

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

test('manual Maka Server connection requires a Root ID, endpoint, and token', () => {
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

test('SSH package help distinguishes missing libraries and incompatible glibc', () => {
  const loaderError =
    '/home/dev/.maka/ssh-runtime/0.3.0/maka: error while loading shared libraries: libXi.so.6: cannot open shared object file: No such file or directory';
  assert.deepEqual(sshRuntimeDependency('ssh', 'Host helper stderr: ' + loaderError), {
    kind: 'library',
    library: 'libXi.so.6',
  });
  assert.deepEqual(
    sshRuntimeDependency(
      'ssh',
      "/lib/x86_64-linux-gnu/libc.so.6: version `GLIBC_2.39' not found (required by maka)",
    ),
    { kind: 'libc' },
  );
  assert.equal(sshRuntimeDependency('server', loaderError), undefined);
  assert.equal(sshRuntimeDependency('ssh', 'Host key verification failed.'), undefined);
  assert.equal(sshRuntimeDependency('ssh', 'No such file or directory'), undefined);
});
