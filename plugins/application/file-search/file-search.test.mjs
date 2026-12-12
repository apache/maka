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
import { fileTrashDescriptor, isSameOrChildPath } from './paths.ts';

test('fileTrashDescriptor is macOS-only and isSameOrChildPath avoids prefix collisions', () => {
  const tr = (key, params = {}) =>
    key.replace(/\{(\w+)\}/g, (_, name) => String(params[name] ?? ''));

  assert.equal(fileTrashDescriptor('C:\\Users\\alice\\report.pdf', 'windows', tr), null);
  assert.ok(fileTrashDescriptor('/Users/alice/Documents/report.pdf', 'macos', tr));

  assert.equal(isSameOrChildPath('/Users/alice/Docs/Sub', '/Users/alice/Docs/Sub', 'macos'), true);
  assert.equal(
    isSameOrChildPath('/Users/alice/Docs/Sub/a.txt', '/Users/alice/Docs/Sub', 'macos'),
    true,
  );
  assert.equal(
    isSameOrChildPath('/Users/alice/Docs/Sub2/a.txt', '/Users/alice/Docs/Sub', 'macos'),
    false,
  );
});
