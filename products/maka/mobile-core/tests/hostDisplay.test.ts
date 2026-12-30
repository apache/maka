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
import { duplicateHostIds, hostSourceLabels } from '../app/screens/settings/hostDisplay.ts';

const paired = { rootId: 'one', hostName: 'Studio', peerId: 'peer', endpoints: [], paired: true };

test('sources describe saved pairings and directory membership, not the current route', () => {
  assert.deepEqual(hostSourceLabels(paired), ['Paired']);
  assert.deepEqual(hostSourceLabels({ ...paired, mirrored: true }), ['Maka Server', 'Paired']);
  assert.deepEqual(hostSourceLabels({ ...paired, mirrored: true, paired: false }), ['Maka Server']);
  assert.deepEqual(hostSourceLabels({ ...paired, ephemeral: true, paired: false }), []);
});

test('same-name computers get short, distinct root IDs including truncated collisions', () => {
  const one = { ...paired, rootId: 'abcd0000000000001111' };
  const two = { ...paired, rootId: 'abcd9999999999991111', hostName: ' studio ' };
  const three = { ...paired, rootId: '12340000000000005678' };
  assert.equal(duplicateHostIds([one]).size, 0);
  const ids = duplicateHostIds([two, three, one]);
  assert.equal(ids.get(one.rootId), 'abcd…1111 (1)');
  assert.equal(ids.get(two.rootId), 'abcd…1111 (2)');
  assert.equal(ids.get(three.rootId), '1234…5678');
  assert.deepEqual(duplicateHostIds([one, two, three]), ids);
});
