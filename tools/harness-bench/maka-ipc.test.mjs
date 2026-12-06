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
import { test } from 'node:test';
import { decodeFrames, encodeFrame, runMakaHostIpc } from './maka-ipc.mjs';

const unicodeFrame = Buffer.from('000000137b2276616c7565223a22e7a8b3f09f8cb1227d', 'hex');
const readyFrame = Buffer.from('000000107b226b696e64223a227265616479227d', 'hex');

test('encodes a four-byte big-endian UTF-8 byte count followed by JSON', () => {
  assert.deepEqual(encodeFrame({ value: '稳🌱' }), unicodeFrame);
});

test('parses fragmented prefixes and UTF-8, then a coalesced frame', async () => {
  const wire = Buffer.concat([unicodeFrame, readyFrame]);
  const chunks = [
    wire.subarray(0, 1),
    wire.subarray(1, 4),
    wire.subarray(4, 15),
    wire.subarray(15),
  ];
  assert.deepEqual(await Array.fromAsync(decodeFrames(chunks)), [
    { value: '稳🌱' },
    { kind: 'ready' },
  ]);
});

test('rejects an incomplete prefix or body at EOF', async () => {
  for (const partial of [unicodeFrame.subarray(0, 3), unicodeFrame.subarray(0, -1)]) {
    await assert.rejects(
      Array.fromAsync(decodeFrames([readyFrame, partial])),
      /before a complete frame/,
    );
  }
});

test('rejects zero length, invalid UTF-8 and invalid JSON', async () => {
  await assert.rejects(Array.fromAsync(decodeFrames([Buffer.alloc(4)])), /frame length/);
  await assert.rejects(Array.fromAsync(decodeFrames([Buffer.from('0000000322ff22', 'hex')])), {
    code: 'ERR_ENCODING_INVALID_ENCODED_DATA',
  });
  await assert.rejects(
    Array.fromAsync(decodeFrames([Buffer.from('000000017b', 'hex')])),
    SyntaxError,
  );
});

test('rejects an ambiguous single invocation before opening the Host', async () => {
  const lane = { logicalLane: 'one', model: 'mock-model', prompt: 'edit', workspace: '/tmp/lane' };
  await assert.rejects(
    runMakaHostIpc({
      root: '/tmp/unused',
      batch: false,
      lanes: [lane, { ...lane, logicalLane: 'two' }],
    }),
    /exactly one in single mode/,
  );
});
