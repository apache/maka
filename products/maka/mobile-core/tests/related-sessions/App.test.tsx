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

import { expect, open, test } from 'nsh/test';

test('the picker scrolls in both directions and the final side question clears the bottom inset', async () => {
  const app = await open('./App.tsx');
  const picker = 'id:family-picker';
  const first = 'id:family-row:2';
  const last = 'id:family-row:last';
  await app.waitFor(first);
  const start = app.layout(first)!.y;
  await app.scroll(picker, 120);
  const scrolled = app.layout(first)!.y;
  expect(scrolled).toBeLessThan(start - 40);
  await app.scroll(picker, -70);
  expect(app.layout(first)!.y).toBeGreaterThan(scrolled + 20);

  // press() can scroll a target into view itself. Check its frame before tapping it.
  const visible = () => {
    const viewport = app.layout(picker)!;
    const row = app.layout(last);
    return (
      !!row &&
      row.height >= 44 &&
      row.y >= viewport.y &&
      row.y + row.height <= viewport.y + viewport.height - 16
    );
  };
  expect(visible()).toBe(false);
  for (let i = 0; i < 24 && !visible(); i++) await app.scroll(picker, 240);
  expect(visible()).toBe(true);
  await app.press(last);
  await app.waitFor('text:side:last');
});

test('a task has a separate named reference target and just one sheet title', async () => {
  const app = await open('./App.tsx', { host: { params: { tasks: true } } });
  const reference = 'role:button[Add a reference · Conversation 0]';
  await app.waitFor(reference);
  await app.waitFor('text:#2 · Review');
  expect(app.texts().includes('#1 · Review')).toBe(false);
  const row = app.layout('id:family-row:0')!;
  const action = app.layout(reference)!;
  expect(action.x - row.x - row.width).toBeGreaterThanOrEqual(8);
  expect(Math.min(action.width, action.height)).toBeGreaterThanOrEqual(44);
  expect(app.texts().filter((text) => text.startsWith('Subagents'))).toEqual(['Subagents']);
  expect(app.texts().includes('Current conversation: Conversation root')).toBe(false);
});
