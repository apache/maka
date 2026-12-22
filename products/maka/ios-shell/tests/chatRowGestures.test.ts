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
import { actionWidth, revealOffset, rowReveal } from '../app/screens/chats/chatRowGestures.ts';

test('a short drag closes, full swipes stop at the available buttons', () => {
  assert.equal(revealOffset(-15, false), 0);
  assert.equal(revealOffset(-390, false), -2 * actionWidth);
  assert.equal(revealOffset(390, false), actionWidth);
  assert.equal(revealOffset(390, true), 0);
});

test('a tap dismisses once, and removing a closing row cannot dismiss its successor', () => {
  const list = rowReveal();
  const closed: string[] = [];
  const first = () => closed.push('first');
  const second = () => closed.push('second');
  list.reveal(first);
  list.reveal(first);
  list.reveal(second);
  assert.deepEqual(closed, ['first']);
  list.forget(first);
  assert.equal(list.dismiss(), true);
  assert.equal(list.dismiss(), false);
  assert.deepEqual(closed, ['first', 'second']);
});
