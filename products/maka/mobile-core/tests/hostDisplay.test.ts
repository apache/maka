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
import { duplicateHostNames, hostSourceLabel } from '../app/screens/settings/hostDisplay.ts';

const paired = { rootId: 'one', hostName: 'Studio', peerId: 'peer', endpoints: [] };

test('computer source describes the directory entry, not the connection transport', () => {
  assert.equal(hostSourceLabel(paired), 'Paired');
  assert.equal(hostSourceLabel({ ...paired, mirrored: true, serverBinding: null }), 'Maka Server');
  assert.equal(hostSourceLabel({ ...paired, ephemeral: true }), 'WebSocket');
});

test('different computers with the same name are marked for root ID disambiguation', () => {
  assert.deepEqual([...duplicateHostNames([paired])], []);
  assert.deepEqual(
    [...duplicateHostNames([paired, { ...paired, rootId: 'two', hostName: ' studio ' }])],
    ['studio'],
  );
});
