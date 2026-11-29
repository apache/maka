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
import { contracts } from '../../../../packages/plugin-sdk/src/contracts.ts';
import facts from '../../../../plugins/agent/providers/data/catalog-facts.json' with {
  type: 'json',
};
import { brandMark, brandSource, brandTint } from '../app/brandIcons.ts';

test('every catalog preset and the native ChatGPT subscription resolve to artwork', () => {
  for (const id of [...Object.keys(facts), 'chatgpt']) {
    const mark = brandMark(id);
    assert.notEqual(mark, 'provider', id);
    assert.match(decodeURIComponent(brandSource(mark)), /<path\s/, id);
  }
  assert.equal(brandMark('chatgpt'), brandMark('openai'));
});

test('external runtime identities resolve independently of model and connection names', () => {
  const schema = contracts.agent.interface.methods.externalAgents.output;
  for (const runtime of schema.$defs.AgentNativeRuntime.enum) {
    assert.notEqual(brandMark(runtime, true), 'agent', runtime);
  }
  for (const id of ['unknown', '__proto__', 'constructor', '']) {
    assert.equal(brandMark(id), 'provider');
    assert.equal(brandMark(id, true), 'agent');
  }
});

test('template artwork follows the active foreground, full-color marks retain their paints', () => {
  for (const foreground of ['#1c1d1f', '#f0f1f3']) {
    for (const id of ['openai', 'github-copilot', 'xai', 'openrouter', 'unknown']) {
      assert.equal(brandTint(brandMark(id), foreground), foreground, id);
    }
    for (const id of ['google', 'anthropic', 'mistral']) {
      assert.equal(brandTint(brandMark(id), foreground), undefined, id);
    }
  }
});
