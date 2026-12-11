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
import { userMessagePreview } from '../../../../plugins/shared/userMessagePreview.ts';

test('short messages do not need a preview', () => {
  for (const text of ['', '看下这个问题 🙂', 'one\ntwo\nthree\nfour\nfive', 'x'.repeat(320)]) {
    assert.equal(userMessagePreview(text), null);
  }
});

test('long log lines are bounded without splitting a Unicode surrogate pair', () => {
  const log = 'x'.repeat(319) + '🙂' + 'A+/8'.repeat(5000);
  assert.equal(userMessagePreview(log), 'x'.repeat(319) + '…');
});

test('short lines are folded when the message has many of them', () => {
  assert.equal(
    userMessagePreview('one\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix'),
    'one\ntwo\nthree\nfour\nfive…',
  );
});
