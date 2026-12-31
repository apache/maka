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
import { clipboardFilePath, formatFilePath, workspaceLeaf } from '../app/state/filePath.ts';

test('copying a displayed file path preserves literal backslashes and undecodable bytes', () => {
  for (const path of ['logs/a\\b.txt', 'logs/a\\\\b.txt', 'logs/\\377.txt']) {
    assert.equal(clipboardFilePath(formatFilePath(Buffer.from(path))), path);
  }
  const escaped = formatFilePath(Buffer.from([92, 255]));
  assert.equal(escaped, String.raw`\\\377`);
  assert.equal(clipboardFilePath(escaped), escaped);
  assert.equal(clipboardFilePath(formatFilePath(Buffer.from('資料/雪 ☃.txt'))), '資料/雪 ☃.txt');
  assert.equal(clipboardFilePath(String.raw`literal\\name\377`), String.raw`literal\\name\377`);
});

test('workspace names respect host separators and preserve literal POSIX backslashes', () => {
  assert.equal(workspaceLeaf('D:\\Demo\\ServerTools\\'), 'ServerTools');
  assert.equal(workspaceLeaf('\\\\nas\\projects\\Spring\\'), 'Spring');
  assert.equal(workspaceLeaf('D:/Demo\\ServerTools/'), 'ServerTools');
  assert.equal(workspaceLeaf('/home/demo/release\\weekly'), 'release\\weekly');
  assert.equal(workspaceLeaf('/'), undefined);
  assert.equal(workspaceLeaf(undefined), undefined);
});
