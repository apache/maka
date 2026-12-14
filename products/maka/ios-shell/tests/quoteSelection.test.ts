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
import { exceedsQuoteLimit, foldedReplySegment } from '../app/screens/chats/quoteSelection.ts';
import type { HistoryRow } from '../app/state/chat';

const row = (key: string, role: 'user' | 'assistant', text: string): HistoryRow =>
  ({ key, text, first: { role, field: 'body' } }) as HistoryRow;
const field = (row: HistoryRow) => row.key;

test('a folded reply only includes the selected side of a steer', () => {
  const before = row('before', 'assistant', 'old prose');
  const steer = row('steer', 'user', 'change direction');
  const after = row('after', 'assistant', 'new answer');
  const history = [before, steer, after];
  assert.deepEqual(foldedReplySegment(history, [after], field), [after]);
  assert.deepEqual(foldedReplySegment(history, [before], field), [before]);
  assert.equal(foldedReplySegment(history, [row('missing', 'assistant', 'x')], field), undefined);
});

test('quote budget counts only distinct trimmed additions', () => {
  const quote = (sourceKey: string, text: string) => ({ sourceKey, reference: { text } });
  const existing = [quote('one', 'text')];
  assert.equal(
    exceedsQuoteLimit(existing, [quote('one', ' text '), quote('two', 'new')], 2),
    false,
  );
  assert.equal(
    exceedsQuoteLimit(existing, [quote('two', 'new'), quote('three', 'other')], 2),
    true,
  );
  assert.equal(exceedsQuoteLimit(existing, [quote('one', 'text')], 1), false);
});
