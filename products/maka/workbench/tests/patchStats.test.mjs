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
import { countPatchLines } from '../app/patchStats.ts';

const loop = [
  'diff --git "a/loop.c" "b/loop.c"',
  'index 1111111..2222222 100644',
  '--- "a/loop.c"',
  '+++ "b/loop.c"',
  '@@ -1,4 +1,4 @@',
  ' int f(int i) {',
  '---i;',
  '+++i;',
  ' return i;',
  ' }',
  '',
].join('\n');
const plain = [
  'diff --git "a/plain.c" "b/plain.c"',
  'index 3333333..4444444 100644',
  '--- "a/plain.c"',
  '+++ "b/plain.c"',
  '@@ -1,4 +1,4 @@',
  ' int g(int i) {',
  '-  i--;',
  '+  i++;',
  ' return i;',
  ' }',
  '',
].join('\n');

test('hunk lines whose text starts with -- or ++ count as changes', () => {
  assert.deepEqual(countPatchLines(loop), { added: 1, deleted: 1 });
});

test('file headers of later files in a combined patch are not counted', () => {
  assert.deepEqual(countPatchLines(plain + loop), { added: 2, deleted: 2 });
  assert.deepEqual(countPatchLines(plain), { added: 1, deleted: 1 });
});
