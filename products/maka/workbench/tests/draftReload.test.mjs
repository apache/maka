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
import { decideDraftReload } from '../../../../plugins/agent/conversations/ui/draftReload.ts';

test('a delayed reload never rewinds a revision saved locally while it was in flight', () => {
  assert.equal(decideDraftReload(5, 3, false), 'ignore');
  assert.equal(decideDraftReload(5, 5, false), 'ignore');
});

test('typing during a reload keeps the local edit and advances the revision base', () => {
  assert.equal(decideDraftReload(3, 4, true), 'advance');
});

test('a reload without concurrent typing applies the newer stored draft', () => {
  assert.equal(decideDraftReload(3, 4, false), 'apply');
});
