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
  classifyModelDiscoveryOutcome,
  connectionModelCountLabel,
} from '../app/state/settings/modelDiscovery.ts';

test('connectionModelCountLabel omits zero count when discovery is disabled and keeps positive or discoverable counts', () => {
  const fmt = (n: number) => String(n);
  assert.equal(
    connectionModelCountLabel({ discovery: false, enabledModelCount: 0 }, fmt),
    undefined,
  );
  assert.equal(connectionModelCountLabel({ discovery: false, enabledModelCount: 2 }, fmt), '2');
  assert.equal(connectionModelCountLabel({ discovery: true, enabledModelCount: 0 }, fmt), '0');
  assert.equal(connectionModelCountLabel({ discovery: true, enabledModelCount: 5 }, fmt), '5');
});

test('classifyModelDiscoveryOutcome distinguishes ready, empty, and failed results', () => {
  assert.equal(classifyModelDiscoveryOutcome({ kind: 'ready' }), 'ready');
  assert.equal(classifyModelDiscoveryOutcome({ kind: 'empty' }), 'empty');
  assert.equal(classifyModelDiscoveryOutcome({ kind: 'failed' }), 'failed');
  assert.equal(classifyModelDiscoveryOutcome({ kind: 'superseded' }), 'failed');
});
