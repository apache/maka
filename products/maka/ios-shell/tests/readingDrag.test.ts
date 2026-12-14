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
import { createReadingDrag } from '../app/screens/chats/readingDrag.ts';

test('only direct dragging folds context, with a shorter reverse stroke to restore', () => {
  const drag = createReadingDrag();
  assert.equal(drag.move(false, 100, 100, 500), false);
  drag.start();
  assert.equal(drag.move(false, 30, 130, 500), false);
  assert.equal(drag.move(false, 0, 230, 600), false);
  assert.equal(drag.move(false, 20, 250, 600), true);
  assert.equal(drag.move(true, -5, 245, 600), true);
  assert.equal(drag.move(true, -15, 230, 600), false);
  drag.end();
  assert.equal(drag.move(false, 200, 430, 600), false);
});

test('bounce does not count as reading, and reaching the start restores context', () => {
  const drag = createReadingDrag();
  drag.start();
  assert.equal(drag.move(false, 60, 60, 0), false);
  assert.equal(drag.move(false, 65, 5, 500), false);
  assert.equal(drag.move(false, 60, 550, 500), false);
  drag.end();
  drag.start();
  assert.equal(drag.move(true, -50, 500, 500), true);
  assert.equal(drag.move(true, -5, 0, 500), false);
});
