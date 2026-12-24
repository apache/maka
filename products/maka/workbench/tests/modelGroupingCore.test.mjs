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
import { groupModelChoices, sourceGroupKey } from '../app/modelGroupingCore.ts';

const modelChoice = (connectionId, modelId, sourceName, label, remote = {}) => ({
  label,
  sourceName,
  thinkingLevels: [],
  defaultThinkingLevel: null,
  ...remote,
  selection: {
    kind: 'model',
    ...(remote.hostRootId ? { hostRootId: remote.hostRootId } : {}),
    connectionId,
    modelId,
    thinkingLevel: null,
  },
});

const executorChoice = (runtime, model, sourceName, label, remote = {}) => ({
  label,
  sourceName,
  thinkingLevels: [],
  defaultThinkingLevel: null,
  ...remote,
  selection: {
    kind: 'executor',
    selection: {
      ...(remote.hostRootId ? { hostRootId: remote.hostRootId } : {}),
      executor: 'external',
      settings: { runtime, model, thinkingLevel: null },
    },
  },
});

test('groupModelChoices preserves provider order, merges matching sources, and separates remote hosts', () => {
  assert.deepEqual(groupModelChoices([]), []);

  const choices = [
    modelChoice('openai', 'gpt-5', 'OpenAI', 'GPT-5'),
    executorChoice('codex', null, 'Native CLI · Codex', 'Codex · native default'),
    modelChoice('openai', 'o4-mini', 'OpenAI', 'o4-mini'),
    executorChoice('codex', 'gpt-5-codex', 'Native CLI · Codex', 'GPT-5 Codex'),
    modelChoice('openai', 'gpt-5', 'OpenAI', 'GPT-5', {
      hostRootId: 'root-remote',
      hostName: 'Lab Mac',
    }),
  ];

  const groups = groupModelChoices(choices);
  assert.equal(groups.length, 3);
  assert.equal(groups[0].key, 'model::openai');
  assert.equal(groups[0].title, 'OpenAI');
  assert.deepEqual(
    groups[0].choices.map((item) => item.label),
    ['GPT-5', 'o4-mini'],
  );

  assert.equal(groups[1].key, 'executor::codex');
  assert.equal(groups[1].title, 'Native CLI · Codex');
  assert.deepEqual(
    groups[1].choices.map((item) => item.label),
    ['Codex · native default', 'GPT-5 Codex'],
  );

  assert.equal(groups[2].key, 'model:root-remote:openai');
  assert.equal(groups[2].title, 'Lab Mac · OpenAI');
  assert.equal(groups[2].shortTitle, 'OpenAI');
  assert.equal(groups[2].hostName, 'Lab Mac');
  assert.equal(sourceGroupKey(choices[1]), sourceGroupKey(choices[3]));
});
