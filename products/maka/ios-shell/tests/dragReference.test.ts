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
import { dragReference, dragScope } from '../app/screens/chats/dragReference.ts';

test('references cannot cross a host, chat or reconnect boundary', () => {
  const scope = dragScope('a:b', 'c', 0);
  assert.ok(scope);
  assert.equal(dragScope('a:b', 'c', undefined), undefined);
  assert.notEqual(scope, dragScope('a', 'b:c', 0));
  assert.notEqual(scope, dragScope('a:b', 'd', 0));
  assert.notEqual(scope, dragScope('a:b', 'c', 1));
});

test('only known, non-empty local drag keys route to a quote', () => {
  assert.deepEqual(dragReference('file:YQ=='), { kind: 'file', path: 'YQ==' });
  assert.deepEqual(dragReference('message:turn:3'), { kind: 'message', id: 'turn:3' });
  for (const key of ['', 'file:', 'message:', 'unknown:turn:3'])
    assert.equal(dragReference(key), undefined);
});
