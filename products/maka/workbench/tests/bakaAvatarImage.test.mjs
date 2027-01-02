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
import { readBakaAvatarImage } from '../../../../packages/maka-ui/src/bakaAvatar.ts';

test('avatar data URIs preserve the complete binary payload for every supported image type', async () => {
  const bytes = Uint8Array.from({ length: 257 }, (_, index) => index);
  for (const type of ['image/png', 'image/jpeg', 'image/gif', 'image/webp']) {
    const file = new File([bytes], 'avatar', { type });
    const uri = await readBakaAvatarImage({ file, type });
    const response = await fetch(uri);
    assert.equal(response.headers.get('content-type'), type);
    assert.deepEqual(new Uint8Array(await response.arrayBuffer()), bytes);
  }
});

test('an avatar can be exactly 1 MiB but a larger file is rejected even if the picker reads it', async () => {
  const type = 'image/gif';
  const limit = 1024 * 1024;
  const file = new File([new Uint8Array(limit)], 'limit.gif', { type });
  const uri = await readBakaAvatarImage({ file, type });
  assert.equal(Buffer.from(uri.split(',')[1], 'base64').length, limit);
  const oversized = new File([file, 'x'], 'oversized.gif', { type });
  await assert.rejects(readBakaAvatarImage({ file: oversized, type }), /1 MiB/);
});

test('the picker size refusal, empty images and unsupported types are visible errors', async () => {
  await assert.rejects(readBakaAvatarImage({ file: null, status: 'tooLarge' }), /1 MiB/);
  const empty = new File([], 'empty.png', { type: 'image/png' });
  const text = new File(['hello'], 'avatar.gif', { type: 'text/plain' });
  for (const file of [empty, text]) {
    await assert.rejects(readBakaAvatarImage({ file, type: file.type }), /not a supported image/);
  }
});
