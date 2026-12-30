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
import { resolveScopedCreateBackend, sameBackend } from '../app/modelSelectionCore.ts';

test('sameBackend treats newly deserialized equivalent model and executor objects as equal', () => {
  assert.equal(
    sameBackend(
      {
        kind: 'model',
        connectionId: 'c1',
        modelId: 'm1',
        thinkingLevel: 'high',
        serviceTier: null,
      },
      { kind: 'model', connectionId: 'c1', modelId: 'm1', thinkingLevel: 'high' },
    ),
    true,
  );
  assert.equal(
    sameBackend(
      { kind: 'model', connectionId: 'c1', modelId: 'm1', thinkingLevel: 'high' },
      { kind: 'model', connectionId: 'c1', modelId: 'm2', thinkingLevel: 'high' },
    ),
    false,
  );
  assert.equal(
    sameBackend(
      {
        kind: 'executor',
        selection: {
          executor: 'codex',
          settings: { model: 'o3', thinkingLevel: 'high', runtime: null },
        },
      },
      {
        kind: 'executor',
        selection: {
          executor: 'codex',
          settings: { model: 'o3', thinkingLevel: 'high' },
        },
      },
    ),
    true,
  );
  assert.equal(
    sameBackend(
      {
        kind: 'executor',
        selection: { executor: 'codex', settings: { model: 'o3', thinkingLevel: 'high' } },
      },
      {
        kind: 'executor',
        selection: { executor: 'codex', settings: { model: 'o3', thinkingLevel: 'low' } },
      },
    ),
    false,
  );
});

test('resolveScopedCreateBackend prefers validated recentModel, normalizes stale tiers, and falls back to defaultTarget', async () => {
  // 1. Validated recentModel (including external agent runtime) wins without querying defaultTarget.
  const externalBackend = {
    kind: 'executor',
    selection: {
      executor: 'external',
      settings: { runtime: 'codex', model: 'gpt-5.4', thinkingLevel: 'high' },
    },
  };
  let defaultTargetQueried = false;
  const resolvedExternal = await resolveScopedCreateBackend({
    hasSettings: true,
    recentModel: async () => ({ backend: externalBackend, label: 'Codex' }),
    checkModel: async () => ({
      kind: 'ready',
      choice: {
        selection: externalBackend,
        label: 'Codex',
        thinkingLevels: ['low', 'medium', 'high'],
        defaultThinkingLevel: 'medium',
        serviceTiers: [],
      },
    }),
    defaultTarget: async () => {
      defaultTargetQueried = true;
      return { connectionId: 'openai', modelId: 'gpt-5' };
    },
  });
  assert.deepEqual(resolvedExternal, externalBackend);
  assert.equal(defaultTargetQueried, false);

  // 2. Stale serviceTier on a remembered model is normalized via selectionForChoice.
  const staleTierBackend = {
    kind: 'model',
    connectionId: 'anthropic',
    modelId: 'claude-opus-4-6',
    serviceTier: 'fast',
    thinkingLevel: 'high',
  };
  const resolvedNormalized = await resolveScopedCreateBackend({
    hasSettings: true,
    recentModel: async () => ({ backend: staleTierBackend }),
    checkModel: async () => ({
      kind: 'ready',
      choice: {
        selection: {
          kind: 'model',
          connectionId: 'anthropic',
          modelId: 'claude-opus-4-6',
          thinkingLevel: null,
        },
        label: 'Claude Opus 4.6',
        thinkingLevels: ['low', 'medium', 'high'],
        defaultThinkingLevel: 'medium',
        serviceTiers: [],
      },
    }),
    defaultTarget: async () => null,
  });
  assert.deepEqual(resolvedNormalized, {
    kind: 'model',
    connectionId: 'anthropic',
    modelId: 'claude-opus-4-6',
    serviceTier: null,
    thinkingLevel: 'high',
  });

  // 2b. Unsupported thinkingLevel on a remembered model clears explicit effort while keeping the model.
  const staleEffortBackend = {
    kind: 'model',
    connectionId: 'anthropic',
    modelId: 'claude-sonnet-4-6',
    thinkingLevel: 'high',
  };
  const resolvedClearedEffort = await resolveScopedCreateBackend({
    hasSettings: true,
    recentModel: async () => ({ backend: staleEffortBackend }),
    checkModel: async () => ({
      kind: 'ready',
      choice: {
        selection: {
          kind: 'model',
          connectionId: 'anthropic',
          modelId: 'claude-sonnet-4-6',
          thinkingLevel: null,
        },
        label: 'Claude Sonnet 4.6',
        thinkingLevels: ['low'],
        defaultThinkingLevel: 'low',
        serviceTiers: [],
      },
    }),
    defaultTarget: async () => ({ connectionId: 'openai', modelId: 'gpt-5.4' }),
  });
  assert.deepEqual(resolvedClearedEffort, {
    kind: 'model',
    connectionId: 'anthropic',
    modelId: 'claude-sonnet-4-6',
    thinkingLevel: null,
  });

  // 3. Unavailable recentModel falls back cleanly to Host defaultTarget.
  const resolvedFallback = await resolveScopedCreateBackend({
    hasSettings: true,
    recentModel: async () => ({
      backend: {
        kind: 'model',
        connectionId: 'deleted',
        modelId: 'old',
        thinkingLevel: null,
      },
    }),
    checkModel: async () => ({ kind: 'unavailable' }),
    defaultTarget: async () => ({ connectionId: 'openai', modelId: 'gpt-5.4' }),
  });
  assert.deepEqual(resolvedFallback, {
    kind: 'model',
    connectionId: 'openai',
    modelId: 'gpt-5.4',
    thinkingLevel: null,
  });

  // 4. Failing recentModel lookup does not block fallback to defaultTarget.
  const resolvedAfterError = await resolveScopedCreateBackend({
    hasSettings: true,
    recentModel: async () => {
      throw new Error('journal busy');
    },
    checkModel: async () => ({ kind: 'unavailable' }),
    defaultTarget: async () => ({ connectionId: 'openai', modelId: 'gpt-5.4' }),
  });
  assert.deepEqual(resolvedAfterError, {
    kind: 'model',
    connectionId: 'openai',
    modelId: 'gpt-5.4',
    thinkingLevel: null,
  });
});
