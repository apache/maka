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

test('five lines copied with trailing line breaks do not need a preview', () => {
  for (const ending of ['\n', '\r\n', '\n\n  ']) {
    assert.equal(userMessagePreview('a\nb\nc\nd\ne' + ending), null);
  }
});

test('session and room references count by their display labels, not target URIs', () => {
  const id = 'ma_' + '1'.repeat(100);
  const local = '[#Local](maka://session/' + id + ')';
  const remote = '[@Remote](maka://root/' + 'a'.repeat(64) + '/session/' + id + ')';
  const text = [local, remote, local].join(' ');
  assert.equal(userMessagePreview(text, true), null);
  const preview = userMessagePreview(text + '\na\nb\nc\nd\ne');
  assert.equal(preview, '#Local @Remote #Local\na\nb\nc\nd…');
});

test('narrow transcripts fold wide-script text sooner without folding desktop ASCII at the safety cap', () => {
  assert.equal(userMessagePreview('x'.repeat(321)), null);
  assert.equal(userMessagePreview('界'.repeat(81), true), '界'.repeat(80) + '…');
  assert.equal(userMessagePreview('x'.repeat(81), true), null);
});

test('preview preserves punctuation and unescapes brackets in session link labels', () => {
  const labels = ['@reviewer', '#Session (1)', '#A\\]B'];
  const target = 'maka://session/ma_' + '1'.repeat(100);
  const message = labels.map((label) => '[' + label + '](' + target + ')').join(' ');
  assert.equal(userMessagePreview(message, true), null);
  assert.equal(
    userMessagePreview([message, 'a', 'b', 'c', 'd', 'e'].join('\n')),
    '@reviewer #Session (1) #A]B\na\nb\nc\nd…',
  );
});
