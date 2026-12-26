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
import { setImmediate } from 'node:timers/promises';
import { exportWorkspaceFile, readPages } from '../app/state/attachmentTransfer.ts';

test('a completed metadata probe allows four concurrent ranges', async () => {
  const size = 256 * 1024;
  const offsets: number[] = [];
  let active = 0;
  let peak = 0;
  const complete = await readPages(
    1,
    1 + 4 * size,
    1,
    size,
    () => true,
    async (offset) => {
      offsets.push(offset);
      peak = Math.max(peak, ++active);
      await setImmediate();
      active--;
      return size;
    },
    (length, offset) => offset + length,
  );
  assert.ok(complete);
  assert.equal(peak, 4);
  assert.deepEqual(offsets, [1, 1 + size, 1 + 2 * size, 1 + 3 * size]);
});

test('only the staging name is sanitized; reads keep the original path and version', async () => {
  const path = 'reports/record-06:30\\a\x07.csv';
  const events: (string | number)[] = [];
  const payload = Buffer.from('col1,col2\n1,2\n');
  const chunks: Buffer[] = [];
  await exportWorkspaceFile({
    path,
    current: () => true,
    onProgress: (percent) => events.push(percent),
    async stage(name) {
      assert.equal(name, 'record-06_30_a_.csv');
      return {
        async append(data, length) {
          const chunk = Buffer.from(data, 'base64');
          assert.equal(chunk.length, length);
          chunks.push(chunk);
        },
        async share() {
          events.push('share');
        },
        dispose() {
          events.push('dispose');
        },
      };
    },
    async read(target, offset, version) {
      assert.equal(target.bytesBase64, Buffer.from(path).toString('base64'));
      assert.equal(version, offset ? 'v1' : undefined);
      const chunk = payload.subarray(offset, offset + 8);
      return {
        version: 'v1',
        totalBytes: payload.length,
        bytesRead: chunk.length,
        dataBase64: chunk.toString('base64'),
        eof: offset + chunk.length === payload.length,
      };
    },
  });
  assert.deepEqual(Buffer.concat(chunks), payload);
  assert.deepEqual(events, [57, 100, 'share', 'dispose']);
});
