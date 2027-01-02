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
import { questionAnswer } from '../app/questionAnswer.ts';

const idle = new Set<number>();

test('untouched, cleared and whitespace-only fields never count as a skip', () => {
  assert.equal(questionAnswer(1, {}, idle), null);
  assert.equal(questionAnswer(1, { 0: ' \n\t　' }, idle), null);
  assert.equal(questionAnswer(2, { 0: 'Yes' }, idle), null);
  assert.equal(questionAnswer(2, { 1: null }, idle), null);
  assert.equal(questionAnswer(2, { 0: null, 1: '' }, idle), null);
});

test('only explicit skips send null, in question order alongside trimmed answers', () => {
  assert.deepEqual(questionAnswer(1, { 0: null }, idle), { kind: 'question', answers: [null] });
  assert.deepEqual(questionAnswer(3, { 2: ' Other\n', 0: 'Skip', 1: null }, idle), {
    kind: 'question',
    answers: ['Skip', null, 'Other'],
  });
});

test('an IME draft blocks the entire submission until composition ends', () => {
  const values = { 0: null, 1: '输入' };
  assert.equal(questionAnswer(2, values, new Set([1])), null);
  assert.deepEqual(questionAnswer(2, values, idle), { kind: 'question', answers: [null, '输入'] });
});

test('custom answers submit as text even if they match a preset, but not while composing', () => {
  const values = { 0: 'Yes', 1: { custom: ' Yes ' }, 2: null };
  assert.equal(questionAnswer(3, values, new Set([1])), null);
  assert.deepEqual(questionAnswer(3, values, idle), {
    kind: 'question',
    answers: ['Yes', 'Yes', null],
  });
  assert.equal(questionAnswer(1, { 0: { custom: '  ' } }, idle), null);
});
