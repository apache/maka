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
  clampQuestionStep,
  findUnansweredQuestionStep,
  isQuestionAnswerReady,
  nextQuestionStep,
} from '../app/interactionQuestion.ts';

test('clampQuestionStep bounds indices across empty, single, and multi-question lists', () => {
  assert.equal(clampQuestionStep(0, 0), 0);
  assert.equal(clampQuestionStep(3, 1), 0);
  assert.equal(clampQuestionStep(-2, 3), 0);
  assert.equal(clampQuestionStep(1, 3), 1);
  assert.equal(clampQuestionStep(5, 3), 2);
});

test('isQuestionAnswerReady accepts explicit skip or non-blank text and rejects blank drafts', () => {
  assert.equal(isQuestionAnswerReady(undefined), false);
  assert.equal(isQuestionAnswerReady({ other: false, value: undefined }), false);
  assert.equal(isQuestionAnswerReady({ other: true, value: '' }), false);
  assert.equal(isQuestionAnswerReady({ other: true, value: '   ' }), false);
  assert.equal(isQuestionAnswerReady({ other: false, value: null }), true);
  assert.equal(isQuestionAnswerReady({ other: false, value: 'Option A' }), true);
  assert.equal(isQuestionAnswerReady({ other: true, value: 'Custom' }), true);
});

test('nextQuestionStep advances to the next unanswered question, wraps around, and clamps when complete', () => {
  const answers = [
    { other: false, value: 'A' },
    { other: false, value: undefined },
    { other: false, value: 'C' },
  ];
  assert.equal(nextQuestionStep(0, 3, answers), 1);
  assert.equal(nextQuestionStep(2, 3, answers), 1);
  assert.equal(findUnansweredQuestionStep(2, 3, answers), 1);
  assert.equal(
    nextQuestionStep(0, 3, [
      { other: false, value: 'A' },
      { other: false, value: 'B' },
      { other: false, value: undefined },
    ]),
    2,
  );
  assert.equal(
    nextQuestionStep(2, 3, [
      { other: false, value: undefined },
      { other: false, value: undefined },
      { other: false, value: 'C' },
    ]),
    0,
  );
  const complete = [
    { other: false, value: 'A' },
    { other: false, value: 'B' },
    { other: false, value: null },
  ];
  assert.equal(findUnansweredQuestionStep(2, 3, complete), null);
  assert.equal(nextQuestionStep(0, 3, complete), 1);
  assert.equal(nextQuestionStep(2, 3, complete), 2);
  assert.equal(nextQuestionStep(0, 1, [{ other: false, value: 'A' }]), 0);
});
