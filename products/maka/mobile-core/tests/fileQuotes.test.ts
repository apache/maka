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
import { fileQuote } from '../app/draftQuotes.ts';
import { selectFiles } from '../app/state/fileQuotes.ts';

test('overlapping strokes only spend remaining draft slots on distinct new paths', () => {
  const existing = [fileQuote('a.ts'), { sourceKey: 'message:one' }];
  const first = selectFiles([], ['a.ts', 'src/b.ts', 'src/b.ts'], existing, 4);
  const next = selectFiles(first, ['src/b.ts', 'test/b.ts', 'c.ts'], existing, 4);
  assert.deepEqual(next, ['src/b.ts', 'test/b.ts']);
  assert.deepEqual(selectFiles([], ['a.ts', 'b.ts'], existing, 2), []);
});

test('a diff snippet does not shadow a whole-file reference or leak into its text', () => {
  const snippet = fileQuote('a.ts', 1, { side: 'old', text: 'removed line' });
  const paths = selectFiles([], ['a.ts'], [snippet], 2);
  assert.deepEqual(
    paths.map((path) => fileQuote(path).reference),
    [{ label: 'a.ts:1', text: 'a.ts:1' }],
  );
});

test('diff quotes preserve indentation and use the label for whitespace-only lines', () => {
  const text = '  return value;  ';
  assert.equal(fileQuote('a.ts', 3, { side: 'new', text }).reference.text, text);
  assert.equal(fileQuote('a.ts', 4, { side: 'old', text: '  \t' }).reference.text, 'a.ts:4');
});
