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
import { codeBlockReader, splitCodeLines } from '../app/codeBlockReader.ts';

test('line numbers count logical lines including trailing blank lines', () => {
  const code = 'one\r\ntwo\rthree\n\n';
  assert.deepEqual([...splitCodeLines(code)], ['one', 'two', 'three', '', '']);
  assert.equal(codeBlockReader({ code }).lineCount, 5);
  assert.equal(codeBlockReader({ code: 'one' }).lineCount, 1);
});

test('an empty block has no lines and an unnamed language uses the localized plain text label', () => {
  assert.deepEqual([...splitCodeLines('')], []);
  assert.deepEqual(codeBlockReader({ code: '' }), { code: '', language: null, lineCount: 0 });
  assert.equal(codeBlockReader({ code: ' ', language: ' \t' }).language, null);
  assert.equal(codeBlockReader({ code: ' ', language: ' PlainText ' }).language, null);
  assert.equal(codeBlockReader({ code: ' ', language: '  C++ ' }).language, 'C++');
});

test('Copy keeps indentation, Unicode, mixed line endings and trailing whitespace verbatim', () => {
  const code = '\t  你好 👋\r\n\t\r  x  \n';
  const reader = codeBlockReader({ code, language: 'ts' });
  assert.equal(reader.code, code);
  assert.deepEqual([...splitCodeLines(reader.code)], ['\t  你好 👋', '\t', '  x  ', '']);
});

test('large blocks retain every line and the entire unbroken tail for copying', () => {
  const code = 'x\r\n'.repeat(100_000) + 'Z'.repeat(1_000_000);
  const reader = codeBlockReader({ code });
  assert.equal(reader.lineCount, 100_001);
  assert.equal(reader.code, code);
});
