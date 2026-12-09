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
import { parseSettingsApprovalChanges } from '../app/settingsApprovalDiff.ts';

test('parses single and multiple field diffs including booleans and nulls', () => {
  assert.deepEqual(parseSettingsApprovalChanges('update[language: "auto" -> "zh-CN"]'), [
    { field: 'language', before: '"auto"', after: '"zh-CN"' },
  ]);

  assert.deepEqual(
    parseSettingsApprovalChanges(
      'update[language: "auto" -> "ja", memory.agentReadEnabled: false -> true, compactionPrompt: null -> "Keep diffs concise", shell.titles: true -> false]',
    ),
    [
      { field: 'language', before: '"auto"', after: '"ja"' },
      { field: 'memory.agentReadEnabled', before: 'false', after: 'true' },
      { field: 'compactionPrompt', before: 'null', after: '"Keep diffs concise"' },
      { field: 'shell.titles', before: 'true', after: 'false' },
    ],
  );
});

test('handles strings containing commas, arrows, colons, brackets, escapes, and preview ellipsis', () => {
  const method =
    'update[compactionPrompt: "old, a -> b: [x]" -> "new \"quoted\", c -> d, [y]"..., personalization.displayName: "" -> "Alex\\Kim"]';
  assert.deepEqual(parseSettingsApprovalChanges(method), [
    {
      field: 'compactionPrompt',
      before: '"old, a -> b: [x]"',
      after: '"new \"quoted\", c -> d, [y]"...',
    },
    {
      field: 'personalization.displayName',
      before: '""',
      after: '"Alex\\Kim"',
    },
  ]);
});

test('returns null on malformed or unrelated service approval methods so UI falls back safely', () => {
  assert.equal(parseSettingsApprovalChanges(''), null);
  assert.equal(parseSettingsApprovalChanges('update[]'), null);
  assert.equal(parseSettingsApprovalChanges('other[language: "auto" -> "en"]'), null);
  assert.equal(parseSettingsApprovalChanges('update[language: "auto"]'), null);
  assert.equal(parseSettingsApprovalChanges('update[language: "unterminated -> "en"]'), null);
  assert.equal(parseSettingsApprovalChanges('update[bad field: "a" -> "b"]'), null);
  assert.equal(parseSettingsApprovalChanges('update[language: "auto" -> "en", ]'), null);
});
