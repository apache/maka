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
  buildDictationPolicyForConnection,
  canonicalDictationPolicy,
  dictationSummaryParts,
  isConnectionEligibleForDictationForm,
  isLoopbackBaseUrl,
  LEGACY_DICTATION_CONNECTION_ID,
  resolveEffectiveDictationSelection,
} from '../app/dictationSettingsCore.ts';

function makeChoice(overrides = {}) {
  return {
    name: 'OpenAI',
    providerName: 'openai',
    basis: { connectionId: 'conn-openai', revision: 1 },
    supportedProtocols: ['openai_audio_transcriptions'],
    defaultProtocol: 'openai_audio_transcriptions',
    defaultModel: 'gpt-4o-mini-transcribe',
    backendKind: 'connection',
    executionSite: 'settings_host',
    audioDestination: 'remote_endpoint',
    recognitionMode: 'batch',
    isLoopback: false,
    endpointHost: 'api.openai.com',
    hasCredential: true,
    apiKeyRequired: true,
    ready: true,
    blockedReason: null,
    ...overrides,
  };
}

test('connection eligibility allows DeepSeek, HTTPS OpenAI-compatible, and loopback servers while rejecting plaintext remote and Anthropic', () => {
  assert.deepEqual(isConnectionEligibleForDictationForm('deepseek', 'https://api.deepseek.com'), {
    eligible: true,
    apiKeyRequired: true,
    isLoopback: false,
  });
  assert.deepEqual(isConnectionEligibleForDictationForm('openai', 'https://api.openai.com/v1'), {
    eligible: true,
    apiKeyRequired: true,
    isLoopback: false,
  });
  assert.deepEqual(isConnectionEligibleForDictationForm('groq', 'https://api.groq.com/openai/v1'), {
    eligible: true,
    apiKeyRequired: true,
    isLoopback: false,
  });
  assert.deepEqual(isConnectionEligibleForDictationForm('localai', 'http://127.0.0.1:8000/v1'), {
    eligible: true,
    apiKeyRequired: false,
    isLoopback: true,
  });
  assert.deepEqual(
    isConnectionEligibleForDictationForm('openai-compatible', 'http://localhost:8080/v1'),
    { eligible: true, apiKeyRequired: false, isLoopback: true },
  );
  assert.equal(
    isConnectionEligibleForDictationForm('openai-compatible', 'http://api.example.com/v1').eligible,
    false,
  );
  assert.equal(
    isConnectionEligibleForDictationForm('anthropic', 'https://api.anthropic.com').eligible,
    false,
  );
  assert.equal(isLoopbackBaseUrl('http://[::1]:8000/v1'), true);
  assert.equal(isLoopbackBaseUrl('https://api.openai.com/v1'), false);
});

test('canonicalDictationPolicy trims hints and strips model for deepseek_tools_asr', () => {
  assert.deepEqual(
    canonicalDictationPolicy({
      target: {
        kind: 'connection',
        connectionId: ' conn-ds ',
        protocol: 'deepseek_tools_asr',
        model: 'ignored',
      },
      allowLoopback: false,
      language: '  zh  ',
      prompt: '   ',
    }),
    {
      target: {
        kind: 'connection',
        connectionId: 'conn-ds',
        protocol: 'deepseek_tools_asr',
      },
      language: 'zh',
    },
  );
});

test('buildDictationPolicyForConnection switches protocol and default model cleanly', () => {
  const localChoice = makeChoice({
    name: 'Local Whisper',
    providerName: 'localai',
    basis: { connectionId: 'conn-local', revision: 2 },
    defaultModel: 'whisper-1',
    audioDestination: 'host_loopback',
    isLoopback: true,
    endpointHost: '127.0.0.1:8000',
    apiKeyRequired: false,
    hasCredential: false,
  });

  const next = buildDictationPolicyForConnection(
    { allowLoopback: true, language: 'en' },
    localChoice,
  );
  assert.deepEqual(next, {
    target: {
      kind: 'connection',
      connectionId: 'conn-local',
      protocol: 'openai_audio_transcriptions',
      model: 'whisper-1',
    },
    allowLoopback: true,
    language: 'en',
  });
});

test('resolveEffectiveDictationSelection honors persisted target, loopback blocks, legacy fallback, and auto-pick', () => {
  const localBlocked = makeChoice({
    name: 'Local Whisper',
    providerName: 'localai',
    basis: { connectionId: 'conn-local', revision: 1 },
    audioDestination: 'host_loopback',
    isLoopback: true,
    endpointHost: '127.0.0.1:8000',
    ready: false,
    blockedReason: 'loopback_not_authorized',
  });
  const openai = makeChoice();

  const selectedBlocked = resolveEffectiveDictationSelection({
    policy: {
      target: {
        kind: 'connection',
        connectionId: 'conn-local',
        protocol: 'openai_audio_transcriptions',
        model: 'sensevoice-small',
      },
      allowLoopback: false,
    },
    choices: [openai, localBlocked],
    resolved: null,
    legacyStorageSelection: '',
    hasLegacyKey: false,
  });
  assert.equal(selectedBlocked.kind, 'choice');
  assert.equal(selectedBlocked.ready, false);
  assert.equal(selectedBlocked.blockedReason, 'loopback_not_authorized');
  assert.equal(selectedBlocked.audioDestination, 'host_loopback');
  assert.equal(selectedBlocked.model, 'sensevoice-small');

  const selectedLegacy = resolveEffectiveDictationSelection({
    policy: {},
    choices: [openai],
    resolved: null,
    legacyStorageSelection: LEGACY_DICTATION_CONNECTION_ID,
    hasLegacyKey: true,
  });
  assert.deepEqual(selectedLegacy, { kind: 'legacy', audioDestination: 'remote_endpoint' });

  const autoPicked = resolveEffectiveDictationSelection({
    policy: {},
    choices: [openai, localBlocked],
    resolved: null,
    legacyStorageSelection: '',
    hasLegacyKey: false,
  });
  assert.equal(autoPicked.kind, 'choice');
  assert.equal(autoPicked.choice.basis.connectionId, 'conn-openai');
  assert.deepEqual(dictationSummaryParts(true, autoPicked), {
    kind: 'configured',
    name: 'OpenAI',
    detail: 'gpt-4o-mini-transcribe',
  });
  assert.deepEqual(dictationSummaryParts(false, autoPicked), { kind: 'off' });
});
