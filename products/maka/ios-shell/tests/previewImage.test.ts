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
import { previewImageEvents } from '../app/screens/chats/previewImageEvents.ts';

test('load and layout always propagate but analysis targets only the latest mounted image', () => {
  const events: unknown[] = [];
  const analyzed: symbol[] = [];
  const image = previewImageEvents(
    {
      ref: (view: symbol) => events.push(view),
      onLoad: (event: number) => events.push(['load', event]),
      onLayout: (event: number) => events.push(['layout', event]),
    },
    (view) => analyzed.push(view),
  );
  image.onLoad(1);
  image.onLayout(2);
  assert.deepEqual(analyzed, []);
  const first = Symbol('first');
  const second = Symbol('second');
  image.ref(first);
  image.onLayout(3);
  image.onLoad(4);
  image.ref(second);
  image.onLoad(5);
  image.onLayout(6);
  assert.deepEqual(events, [
    ['load', 1],
    ['layout', 2],
    first,
    ['layout', 3],
    ['load', 4],
    second,
    ['load', 5],
    ['layout', 6],
  ]);
  assert.deepEqual(analyzed, [first, first, second, second]);
});
