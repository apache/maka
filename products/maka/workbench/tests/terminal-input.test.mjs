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
import { controlQueue, mouseAction } from '../app/terminalInput.ts';

test('control batches never pull a resize ahead of earlier input or mix raw input and actions', () => {
  const queue = controlQueue();
  const size = { cols: 80, rows: 24 };
  const move = { type: 'mouse', event: 'move', x: 4, y: 5 };
  const press = { ...move, event: 'press', button: 'left' };
  queue.addData('a');
  queue.addData('b\r');
  queue.addAction(press);
  queue.resize({ cols: 60, rows: 24 });
  queue.resize(size);
  queue.addAction({ ...move, x: 2 });
  queue.addAction(move);
  queue.addAction(press);
  queue.addAction({ ...move, button: 'left' });
  queue.resize(size);
  queue.addData('\x03');
  assert.deepEqual(queue.take(), { input: 'ab\r' });
  assert.deepEqual(queue.take(), { actions: [press] });
  assert.deepEqual(queue.take(), {
    size,
    actions: [move, press, { ...move, button: 'left' }],
  });
  assert.deepEqual(queue.take(), { input: '\x03' });
  assert.equal(queue.take(), null);
});

test('large UTF-8 raw bursts respect controller limits without splitting CRLF or surrogate pairs', () => {
  const queue = controlQueue();
  const text = 'a'.repeat(8191) + '\r\n' + 'b'.repeat(8189) + '🦊' + '漢🦊'.repeat(40000);
  assert.ok(queue.addData(text));
  let read = '';
  for (let batch = queue.take(); batch; batch = queue.take()) {
    assert.ok(typeof batch.input === 'string' && batch.input.length > 0);
    assert.ok(batch.input.isWellFormed());
    assert.ok(!batch.input.endsWith('\r'));
    assert.ok(Buffer.byteLength(batch.input) <= 32768);
    read += batch.input;
  }
  assert.equal(read, text);
});

test('each paste batch fits with complete Host framing, including UTF-8 and CRLF boundaries', () => {
  const queue = controlQueue();
  const text = `${'x'.repeat(8191)}\r\n${'y'.repeat(8189)}🦊${'漢🦊'.repeat(40000)}`;
  assert.ok(queue.addAction({ type: 'paste', text }));
  let read = '';
  let batches = 0;
  for (let batch = queue.take(); batch; batch = queue.take()) {
    assert.ok(!('input' in batch));
    let bytes = 0;
    for (const action of batch.actions) {
      assert.equal(action.type, 'paste');
      assert.ok(action.text.length && action.text.isWellFormed() && !action.text.endsWith('\r'));
      bytes += Buffer.byteLength(action.text) + 12;
      read += action.text;
    }
    assert.ok(bytes <= 32768);
    batches++;
  }
  assert.ok(batches > 1);
  assert.equal(read, text);
});

test('lease confirmation keeps resizes ordered with input received during acquisition', () => {
  const initial = { cols: 90, rows: 30 };
  const latest = { cols: 120, rows: 40 };
  const queue = controlQueue();
  queue.resize(initial);
  queue.addData('a');
  queue.resize(latest);
  queue.confirmSize(initial);
  assert.deepEqual(queue.take(), { input: 'a' });
  assert.deepEqual(queue.take(), { size: latest });
  assert.equal(queue.take(), null);
});

test('a rejected backlog cannot cross a controller boundary', () => {
  const full = controlQueue();
  for (let i = 0; i < 1024; i++) assert.ok(full.addAction({ type: 'key', key: 'x' }));
  assert.equal(full.addAction({ type: 'key', key: 'y' }), false);
  assert.equal(controlQueue().addData('x'.repeat(1024 * 1024 + 1)), false);
  const fresh = controlQueue();
  assert.equal(fresh.take(), null);
});

test('mouse and wheel events map to canonical Host mouse actions', () => {
  assert.deepEqual(
    mouseAction({
      action: 'press',
      button: 'left',
      col: 4,
      row: 1,
      modifiers: { control: true },
    }),
    { type: 'mouse', event: 'press', x: 4, y: 1, button: 'left', modifiers: ['ctrl'] },
  );
  assert.deepEqual(
    mouseAction({
      action: 'wheelDown',
      col: 3,
      row: 2,
      modifiers: { shift: true },
    }),
    { type: 'mouse', event: 'scroll', x: 3, y: 2, direction: 'down', modifiers: ['shift'] },
  );
});

test('motion coalescing keeps modifier transitions in order', () => {
  const queue = controlQueue();
  const move = { type: 'mouse', event: 'move', button: 'left', x: 1, y: 5 };
  const shift = { ...move, modifiers: ['shift'] };
  const ctrl = { ...move, modifiers: ['ctrl'] };
  queue.addAction(move);
  queue.addAction({ ...shift, x: 2 });
  queue.addAction(shift);
  queue.addAction(ctrl);
  queue.addAction(move);
  assert.deepEqual(queue.take(), { actions: [move, shift, ctrl, move] });
});
