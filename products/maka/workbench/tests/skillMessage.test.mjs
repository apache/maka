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
import { userMessagePresentation } from '../app/skillMessageCore.ts';

function makeUserRow(text) {
  return {
    key: 'msg:1',
    field: 'body',
    role: 'user',
    text,
    prefix: true,
  };
}

test('userMessagePresentation keeps standalone exclamation marks as plain text', () => {
  for (const text of ['开!', 'ok!', 'Hello!']) {
    assert.deepEqual(userMessagePresentation(makeUserRow(text)), { kind: 'plain' });
  }
});

test('userMessagePresentation still classifies Markdown image syntax as markdown', () => {
  assert.deepEqual(userMessagePresentation(makeUserRow('![alt](https://example.com/a.png)')), {
    kind: 'markdown',
  });
});
