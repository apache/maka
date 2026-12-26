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
import { liveImageUri, frameResult } from '../app/liveFrames.ts';

const frame = { mimeType: 'image/png', width: 1, height: 1, dataBase64: 'iVBORw0KGgo=' };

test('preview delegates image bytes to the decoder and limits the declared format and size', () => {
  assert.equal(liveImageUri(frame), 'data:image/png;base64,iVBORw0KGgo=');
  assert.equal(
    liveImageUri({ mimeType: 'image/jpeg', width: 8192, height: 2048, dataBase64: '/9j/' }),
    'data:image/jpeg;base64,/9j/',
  );
  assert.throws(() => liveImageUri({ ...frame, mimeType: 'image/gif' }), /JPEG or PNG/);
  for (const [width, height] of [
    [8193, 1],
    [0, 1],
    [1, 1.5],
    [4096, 4097],
  ]) {
    assert.throws(() => liveImageUri({ ...frame, width, height }), /preview limit/);
  }
});

test('the final base64 quartet distinguishes 8 MiB from one extra byte', () => {
  const dataBase64 = Buffer.alloc(8 * 1024 * 1024).toString('base64');
  assert.equal(liveImageUri({ ...frame, dataBase64 }), 'data:image/png;base64,' + dataBase64);
  assert.throws(
    () => liveImageUri({ ...frame, dataBase64: dataBase64.slice(0, -1) + 'A' }),
    /8 MiB/,
  );
});

test('late decode or resize cannot promote a replacement or clear the last presented frame', () => {
  const shown = { id: 1, uri: 'first' };
  const pending = { id: 3, uri: 'latest' };
  const pair = { shown, pending };
  for (const event of ['load', 'error']) {
    assert.deepEqual(frameResult(pair, 2, event), { shown, pending });
    assert.deepEqual(frameResult({}, 3, event), {});
  }
  assert.deepEqual(frameResult(pair, 1, 'load'), { shown, pending });
  assert.deepEqual(frameResult(pair, 1, 'error'), { pending });
  assert.deepEqual(frameResult(pair, 3, 'load'), { shown: pending });
  assert.deepEqual(frameResult(pair, 3, 'error'), {});
});
