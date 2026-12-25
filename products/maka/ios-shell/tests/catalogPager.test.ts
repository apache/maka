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
import { catalogPager } from '../app/screens/chats/catalogPager.ts';

function scroll(y: number, delta: number, height = 600) {
  return { offset: { y }, delta: { y: delta }, size: { height: 600 }, contentSize: { height } };
}

test('a short filtered catalog pages once toward older chats, never on refresh rebound', () => {
  let pages = 0;
  let more = true;
  const pager = catalogPager(
    () => 'working',
    () => more,
    () => pages++,
  );
  pager.start(scroll(-60, 0));
  pager.scroll(scroll(-92, -32));
  pager.scroll(scroll(-60, 32));
  pager.end();
  assert.equal(pages, 0);
  pager.start(scroll(-60, 0));
  pager.scroll(scroll(-48, 12));
  pager.scroll(scroll(-34, 14));
  pager.end();
  assert.equal(pages, 1);
  more = false;
  pager.start(scroll(-60, 0));
  pager.scroll(scroll(-52, 8));
  assert.equal(pages, 1);
});

test('a new scope ignores the previous drag but still supports non-touch edge crossings', () => {
  let scope = 'all';
  const loads: string[] = [];
  const pager = catalogPager(
    () => scope,
    () => true,
    () => loads.push(scope),
  );
  pager.start(scroll(0, 0, 1200));
  scope = 'room';
  pager.scroll(scroll(500, 500, 1200));
  pager.end();
  assert.deepEqual(loads, []);
  pager.scroll(scroll(300, -200, 1200));
  pager.scroll(scroll(450, 150, 1200));
  assert.deepEqual(loads, ['room']);
});

test('a short catalog can page without a touch drag, once per forward crossing', () => {
  let pages = 0;
  const pager = catalogPager(
    () => 'projects',
    () => true,
    () => pages++,
  );
  pager.scroll(scroll(0, 0));
  pager.scroll(scroll(8, 8));
  pager.scroll(scroll(24, 16));
  assert.equal(pages, 1);
  pager.scroll(scroll(0, -24));
  pager.scroll(scroll(8, 8));
  assert.equal(pages, 2);
});

test('a wheel scroll can leave a negative resting inset without crossing zero', () => {
  let pages = 0;
  const pager = catalogPager(
    () => 'projects',
    () => true,
    () => pages++,
  );
  pager.scroll(scroll(-110, 0));
  pager.scroll(scroll(-140, -30));
  pager.scroll(scroll(-110, 30));
  assert.equal(pages, 0);
  pager.scroll(scroll(-80, 30));
  pager.scroll(scroll(-50, 30));
  assert.equal(pages, 1);
});

test('a fresh wheel scroll at the bottom can advance past a page with no matches', () => {
  let pages = 0;
  const pager = catalogPager(
    () => 'filtered',
    () => true,
    () => pages++,
  );
  pager.scroll(scroll(400, 0, 1200));
  pager.scroll(scroll(600, 200, 1200));
  pager.scroll(scroll(604, 4, 1200));
  assert.equal(pages, 1);
  pager.scroll(scroll(600, -4, 1200));
  pager.end();
  pager.scroll(scroll(610, 10, 1200));
  pager.scroll(scroll(620, 10, 1200));
  assert.equal(pages, 2);
});
