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
import { fileTrashDescriptor, isSameOrChildPath, pathLabel } from './paths.ts';

test('fileTrashDescriptor builds platform-appropriate reversible trash confirmation copy', () => {
  const tr = (key, params = {}) =>
    key.replace(/\{(\w+)\}/g, (_, name) => String(params[name] ?? ''));

  assert.deepEqual(pathLabel('/Users/alice/Documents/report.pdf', 'macos'), {
    title: 'report.pdf',
    detail: '~/Documents',
  });
  assert.deepEqual(fileTrashDescriptor('/Users/alice/Documents/report.pdf', 'macos', tr), {
    title: 'Move to Trash',
    confirm: 'Move report.pdf (~/Documents) to the Trash? You can restore it from the Trash later.',
  });

  assert.deepEqual(fileTrashDescriptor('C:\\Users\\alice\\Documents\\report.pdf', 'windows', tr), {
    title: 'Move to Recycle Bin',
    confirm:
      'Move report.pdf (C:\\Users\\alice\\Documents) to the Recycle Bin? You can restore it from the Recycle Bin later.',
  });
  assert.deepEqual(fileTrashDescriptor('C:\\draft.txt', 'windows', tr), {
    title: 'Move to Recycle Bin',
    confirm:
      'Move draft.txt (C:\\) to the Recycle Bin? You can restore it from the Recycle Bin later.',
  });
});

test('isSameOrChildPath matches exact path and nested descendants without prefix collisions', () => {
  assert.equal(isSameOrChildPath('/Users/alice/Docs/Sub', '/Users/alice/Docs/Sub', 'macos'), true);
  assert.equal(
    isSameOrChildPath('/Users/alice/Docs/Sub/a.txt', '/Users/alice/Docs/Sub', 'macos'),
    true,
  );
  assert.equal(
    isSameOrChildPath('/Users/alice/Docs/Sub2/a.txt', '/Users/alice/Docs/Sub', 'macos'),
    false,
  );

  assert.equal(
    isSameOrChildPath('C:\\Users\\Alice\\Sub\\a.txt', 'c:\\users\\alice\\sub', 'windows'),
    true,
  );
  assert.equal(
    isSameOrChildPath('C:\\Users\\Alice\\Sub2\\a.txt', 'C:\\Users\\Alice\\Sub', 'windows'),
    false,
  );
});
