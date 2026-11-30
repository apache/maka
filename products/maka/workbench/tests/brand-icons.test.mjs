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
import { brandMark, brandSource, brandTint } from '../app/brandIcons.ts';

test('custom relays and text-only integrations use the generic connection icon', () => {
  for (const id of [
    'openai-compatible',
    'openai-responses-compatible',
    'anthropic-compatible',
    'github-copilot',
    'githubcopilot',
    'chatgpt',
    'MiniMax-cn',
    'claude-subscription',
    'cloudflare-workers-ai',
    'groq',
    '__proto__',
    'constructor',
    '',
  ]) {
    assert.equal(brandMark(id), 'provider', id);
  }
});

test('runtime identities always use the agent icon, including names shared with providers', () => {
  for (const id of ['codex', 'claude', 'antigravity', 'deepseek', 'unknown']) {
    assert.equal(brandMark(id, true), 'agent', id);
  }
});

test('retained providers resolve their own artwork and preserve the template paint policy', () => {
  assert.equal(brandMark('google'), 'gemini');
  assert.equal(brandMark('moonshot'), 'kimi');
  assert.equal(brandMark('deepseek'), 'deepseek');
  assert.notEqual(brandSource('provider'), brandSource('agent'));
  assert.equal(brandTint(brandMark('moonshot'), '#eee'), '#eee');
  assert.equal(brandTint(brandMark('google'), '#eee'), undefined);
});
