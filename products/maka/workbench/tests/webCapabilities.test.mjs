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
import { readFileSync } from 'node:fs';
import test from 'node:test';

const config = JSON.parse(readFileSync(new URL('../../web-nsh/nsh.json', import.meta.url), 'utf8'));

test('Web capabilities grant only the external origins the browser fetches', () => {
  assert.ok(config.capabilities && typeof config.capabilities === 'object');
  assert.equal('hosts' in config.capabilities.network, false);
  assert.deepEqual(
    [...config.capabilities.network.http].sort((a, b) => a.host.localeCompare(b.host)),
    [
      { host: 'api.github.com', methods: ['GET'], schemes: ['https'] },
      { host: 'raw.githubusercontent.com', methods: ['GET'], schemes: ['https'] },
    ],
  );
});
