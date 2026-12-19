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
import {
  applyDictationPolicyPatch,
  blockedReasonMessageKey,
  buildConnectionTarget,
  hasRelevantLoopback,
  isTextDraftDirty,
  resolveRecordingTarget,
  savedTextDraft,
} from '../app/dictationSettingsCore.ts';

function cloudChoice(overrides = {}) {
  return {
    name: 'OpenAI Cloud',
    providerName: 'openai',
    basis: { connectionId: 'conn-openai', revision: 1 },
    supportedProtocols: ['openai_audio_transcriptions'],
    defaultProtocol: 'openai_audio_transcriptions',
    defaultModel: 'gpt-4o-mini-transcribe',
    audioDestination: 'remote_endpoint',
    endpointHost: 'api.openai.com',
    hasCredential: true,
    apiKeyRequired: true,
    ready: true,
    blockedReason: null,
    ...overrides,
  };
}

function loopbackChoice(overrides = {}) {
  return {
    name: 'Local Whisper',
    providerName: 'openai-compatible',
    basis: { connectionId: 'conn-local', revision: 2 },
    supportedProtocols: ['openai_audio_transcriptions'],
    defaultProtocol: 'openai_audio_transcriptions',
    defaultModel: null,
    audioDestination: 'host_loopback',
    endpointHost: '127.0.0.1:8000',
    hasCredential: false,
    apiKeyRequired: false,
    ready: false,
    blockedReason: 'loopback_not_authorized',
    ...overrides,
  };
}

test('resolveRecordingTarget fails closed when explicit target is blocked or disabled, never falling back to cloud', () => {
  const cloud = cloudChoice();
  const status = {
    revision: 3,
    policy: {
      target: {
        kind: 'connection',
        connectionId: 'conn-local',
        protocol: 'openai_audio_transcriptions',
        model: 'whisper-large-v3',
      },
      allowLoopback: true,
      language: null,
      prompt: null,
    },
    choices: [cloud],
    resolved: {
      connectionId: 'conn-local',
      name: 'Local Whisper',
      providerName: 'openai-compatible',
      basis: { connectionId: 'conn-local', revision: 2 },
      protocol: 'openai_audio_transcriptions',
      model: 'whisper-large-v3',
      audioDestination: 'host_loopback',
      endpointHost: '127.0.0.1:8000',
      ready: false,
      blockedReason: 'connection_disabled',
    },
  };

  assert.deepEqual(resolveRecordingTarget(status, true), {
    kind: 'blocked',
    messageKey: 'The selected connection is disabled. Re-enable it in Models or choose another.',
  });

  // Deleted explicit target also fails closed even when a ready cloud connection and legacy key exist.
  const deletedStatus = {
    ...status,
    resolved: {
      ...status.resolved,
      name: null,
      providerName: null,
      basis: null,
      audioDestination: null,
      endpointHost: null,
      blockedReason: 'connection_missing',
    },
  };
  assert.deepEqual(resolveRecordingTarget(deletedStatus, true), {
    kind: 'blocked',
    messageKey: 'The selected connection was removed. Choose another connection.',
  });

  // Ready resolved target returns its exact basis.
  const readyStatus = {
    revision: 4,
    policy: { target: null, allowLoopback: false, language: null, prompt: null },
    choices: [cloud],
    resolved: {
      connectionId: 'conn-openai',
      name: 'OpenAI Cloud',
      providerName: 'openai',
      basis: cloud.basis,
      protocol: 'openai_audio_transcriptions',
      model: 'gpt-4o-mini-transcribe',
      audioDestination: 'remote_endpoint',
      endpointHost: 'api.openai.com',
      ready: true,
      blockedReason: null,
    },
  };
  assert.deepEqual(resolveRecordingTarget(readyStatus, false), {
    kind: 'ready',
    basis: cloud.basis,
  });

  // Legacy env key is only used when no policy target exists and catalog has no eligible choices.
  assert.deepEqual(
    resolveRecordingTarget(
      {
        revision: 1,
        policy: { target: null, allowLoopback: false, language: null, prompt: null },
        choices: [],
        resolved: null,
      },
      true,
    ),
    { kind: 'legacy' },
  );
});

test('hasRelevantLoopback hides loopback toggle for pure cloud setups and shows it when relevant', () => {
  const cloudOnly = {
    revision: 1,
    policy: { target: null, allowLoopback: false, language: null, prompt: null },
    choices: [cloudChoice()],
    resolved: null,
  };
  assert.equal(hasRelevantLoopback(cloudOnly), false);

  assert.equal(
    hasRelevantLoopback({ ...cloudOnly, choices: [cloudChoice(), loopbackChoice()] }),
    true,
  );
  assert.equal(
    hasRelevantLoopback({
      ...cloudOnly,
      policy: { ...cloudOnly.policy, allowLoopback: true },
    }),
    true,
  );
  assert.equal(
    hasRelevantLoopback({
      ...cloudOnly,
      resolved: {
        connectionId: 'conn-local',
        name: 'Local Whisper',
        providerName: 'openai-compatible',
        basis: null,
        protocol: 'openai_audio_transcriptions',
        model: 'whisper-1',
        audioDestination: 'host_loopback',
        endpointHost: '127.0.0.1:8000',
        ready: false,
        blockedReason: 'connection_disabled',
      },
    }),
    true,
  );
});

test('applyDictationPolicyPatch updates only patched fields and preserves concurrent changes', () => {
  const latestFromAnotherWindow = {
    target: {
      kind: 'connection',
      connectionId: 'conn-openai',
      protocol: 'openai_audio_transcriptions',
      model: 'gpt-4o-mini-transcribe',
    },
    allowLoopback: false,
    language: 'zh',
    prompt: 'Maka',
  };

  // Toggling allowLoopback preserves target, language, and prompt written concurrently elsewhere.
  assert.deepEqual(applyDictationPolicyPatch(latestFromAnotherWindow, { allowLoopback: true }), {
    ...latestFromAnotherWindow,
    allowLoopback: true,
  });

  // Switching target preserves allowLoopback, language, and prompt.
  const dsChoice = cloudChoice({
    name: 'DeepSeek',
    providerName: 'deepseek',
    basis: { connectionId: 'conn-ds', revision: 1 },
    supportedProtocols: ['deepseek_tools_asr'],
    defaultProtocol: 'deepseek_tools_asr',
    defaultModel: null,
  });
  const dsTarget = buildConnectionTarget(dsChoice, latestFromAnotherWindow.target);
  assert.deepEqual(dsTarget, {
    kind: 'connection',
    connectionId: 'conn-ds',
    protocol: 'deepseek_tools_asr',
    model: null,
  });
  assert.deepEqual(applyDictationPolicyPatch(latestFromAnotherWindow, { target: dsTarget }), {
    target: dsTarget,
    allowLoopback: false,
    language: 'zh',
    prompt: 'Maka',
  });
});

test('blockedReasonMessageKey maps all backend reasons to direction-agnostic messages', () => {
  for (const reason of [
    'loopback_not_authorized',
    'missing_credential',
    'missing_model',
    'connection_disabled',
    'connection_missing',
    'connection_not_eligible',
    'unsupported_protocol',
    'unknown_future_reason',
  ]) {
    const key = blockedReasonMessageKey(reason);
    assert.ok(key && key.length > 0, `expected message for ${reason}`);
    assert.equal(/\b(above|below)\b/i.test(key), false, `avoid directional copy in: ${key}`);
  }
  assert.equal(blockedReasonMessageKey(null), null);
});

test('savedTextDraft and isTextDraftDirty normalize whitespace cleanly', () => {
  const saved = savedTextDraft({
    revision: 2,
    policy: {
      target: {
        kind: 'connection',
        connectionId: 'conn-openai',
        protocol: 'openai_audio_transcriptions',
        model: 'gpt-4o-mini-transcribe',
      },
      allowLoopback: false,
      language: 'en',
      prompt: 'Maka',
    },
    choices: [cloudChoice()],
    resolved: null,
  });
  assert.deepEqual(saved, {
    model: 'gpt-4o-mini-transcribe',
    language: 'en',
    prompt: 'Maka',
  });
  assert.equal(
    isTextDraftDirty(
      { model: '  gpt-4o-mini-transcribe  ', language: 'en ', prompt: ' Maka' },
      saved,
    ),
    false,
  );
  assert.equal(isTextDraftDirty({ ...saved, model: 'whisper-1' }, saved), true);
});
