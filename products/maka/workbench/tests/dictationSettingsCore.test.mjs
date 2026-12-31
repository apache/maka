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
  applyLegacyConnectionFallback,
  blockedReasonMessageKey,
  buildConnectionTarget,
  canAutoSelectDictationChoice,
  defaultLanguagePlaceholder,
  defaultModelPlaceholder,
  proprietaryProtocolLabelKey,
  protocolSupportsModelAndHints,
  createDictationPreferences,
  createVoiceAssetsController,
  summarizeVoiceAssetGroup,
  hasQwen3AsrAssets,
  isOnnxWhisperModelId,
  QWEN3_ASR_BUNDLE_IDS,
  QWEN3_ASR_LOCAL_VOICE_MODEL_ID,
  qwen3AssetDescriptionKey,
  qwen3ModelDescriptionKey,
  qwen3ModelOptionTitleKey,
  resolveQwen3Acceleration,
  selectedLocalVoiceModelId,
  WHISPER_BASE_BUNDLE_IDS,
  WHISPER_SMALL_BUNDLE_IDS,
  WHISPER_SMALL_LOCAL_VOICE_MODEL_ID,
  hasRelevantLoopback,
  isTextDraftDirty,
  nextBaselineAfterLocalDiscreteCommit,
  resolveExpectedTextRevision,
  decodePolishModelChoice,
  encodePolishModelChoice,
  formatPolishDictionaryTerms,
  isPolishDictionaryDirty,
  MAX_DICTATION_POLISH_DICTIONARY_TERMS,
  MAX_DICTATION_POLISH_TERM_CHARS,
  normalizeDictationPolishPolicy,
  parsePolishDictionaryTerms,
  POLISH_DEFAULT_MODEL_VALUE,
  resolveRecordingTarget,
  savedPolishDictionaryDraft,
  savedTextDraft,
} from '../app/dictationSettingsCore.ts';
import {
  applyPolishedSpan,
  createPolishEpochTracker,
  shouldPolishDictationOnFinish,
} from '../app/composerDictation.ts';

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

test('resolveExpectedTextRevision preserves revision 0 instead of falling back to newer status', () => {
  assert.equal(resolveExpectedTextRevision(0, 1), 0);
  assert.equal(resolveExpectedTextRevision(0, 5), 0);
  assert.equal(resolveExpectedTextRevision(null, 3), 3);
  assert.equal(resolveExpectedTextRevision(null, 0), 0);
  assert.equal(resolveExpectedTextRevision(null, undefined), 0);
});

test('nextBaselineAfterLocalDiscreteCommit advances only for unconflicted aligned same-page commits', () => {
  const sig = JSON.stringify({ model: 'whisper-1', language: '', prompt: '' });
  // Same-page toggle from rev 0 -> 1 advances baseline to 1.
  assert.equal(
    nextBaselineAfterLocalDiscreteCommit({
      baselineRevision: 0,
      previousRevision: 0,
      committedRevision: 1,
      hadConflict: false,
      previousTextSignature: sig,
      committedTextSignature: sig,
    }),
    1,
  );
  // Concurrent conflict during discrete toggle keeps old baseline so Save catches it.
  assert.equal(
    nextBaselineAfterLocalDiscreteCommit({
      baselineRevision: 1,
      previousRevision: 2,
      committedRevision: 3,
      hadConflict: true,
      previousTextSignature: sig,
      committedTextSignature: sig,
    }),
    1,
  );
  // Baseline already behind pre-commit revision keeps old baseline.
  assert.equal(
    nextBaselineAfterLocalDiscreteCommit({
      baselineRevision: 1,
      previousRevision: 2,
      committedRevision: 3,
      hadConflict: false,
      previousTextSignature: sig,
      committedTextSignature: sig,
    }),
    1,
  );
  // Server text fields changed -> keep old baseline.
  assert.equal(
    nextBaselineAfterLocalDiscreteCommit({
      baselineRevision: 1,
      previousRevision: 1,
      committedRevision: 2,
      hadConflict: false,
      previousTextSignature: sig,
      committedTextSignature: JSON.stringify({ model: 'other', language: '', prompt: '' }),
    }),
    1,
  );
});

function makeSignal(initial) {
  let current = initial;
  const read = () => current;
  read.set = (next) => {
    current = next;
  };
  return read;
}

function makeMemoryStorage(initial = {}) {
  const map = new Map(Object.entries(initial));
  const removed = [];
  return {
    map,
    removed,
    async getItem(key) {
      return map.has(key) ? map.get(key) : null;
    },
    async setItem(key, value) {
      map.set(key, value);
    },
    async removeItem(key) {
      removed.push(key);
      map.delete(key);
    },
  };
}

function deepseekChoice(overrides = {}) {
  return {
    name: 'Official DeepSeek',
    providerName: 'deepseek',
    basis: { connectionId: 'conn-ds', revision: 1 },
    supportedProtocols: ['deepseek_tools_asr'],
    defaultProtocol: 'deepseek_tools_asr',
    defaultModel: null,
    audioDestination: 'remote_endpoint',
    endpointHost: 'api.deepseek.com',
    hasCredential: true,
    apiKeyRequired: true,
    ready: true,
    blockedReason: null,
    ...overrides,
  };
}

function makeMockHost({ initialStatus, legacyEnvKey = false, commitHandler } = {}) {
  let currentStatus = structuredClone(initialStatus);
  return {
    get status() {
      return currentStatus;
    },
    set status(next) {
      currentStatus = structuredClone(next);
    },
    dictationStoragePrefix() {
      return 'dictation:';
    },
    legacyDictationKey() {
      return legacyEnvKey;
    },
    async query(endpoint, method) {
      assert.equal(endpoint, 'settings');
      assert.equal(method, 'dictationStatus');
      return structuredClone(currentStatus);
    },
    async settingsMutation(endpoint, method, input) {
      assert.equal(endpoint, 'settings');
      assert.equal(method, 'updateAssistantPreferences');
      if (commitHandler) {
        const reply = await commitHandler(input, currentStatus, (next) => {
          currentStatus = structuredClone(next);
        });
        return { reply };
      }
      if (input.expectedRevision !== currentStatus.revision) {
        return {
          reply: { kind: 'revision_conflict', currentRevision: currentStatus.revision },
        };
      }
      const nextRev = currentStatus.revision + 1;
      const nextPolicy = input.mutation.value;
      const matchedChoice = nextPolicy.target
        ? currentStatus.choices.find((c) => c.basis.connectionId === nextPolicy.target.connectionId)
        : null;
      currentStatus = {
        ...currentStatus,
        revision: nextRev,
        policy: nextPolicy,
        resolved: matchedChoice
          ? {
              connectionId: matchedChoice.basis.connectionId,
              name: matchedChoice.name,
              providerName: matchedChoice.providerName,
              basis: matchedChoice.basis,
              protocol: nextPolicy.target.protocol,
              model: nextPolicy.target.model ?? null,
              audioDestination: matchedChoice.audioDestination,
              endpointHost: matchedChoice.endpointHost,
              ready: matchedChoice.ready,
              blockedReason: matchedChoice.blockedReason,
            }
          : currentStatus.resolved,
      };
      return { reply: { kind: 'committed', revision: nextRev } };
    },
  };
}

test('Scenario 1: upgrade transition carries forward legacy device connection when two ready providers exist', async () => {
  const ds = deepseekChoice();
  const openai = cloudChoice();
  const hostStatus = {
    revision: 0,
    policy: { target: null, allowLoopback: false, language: null, prompt: null },
    choices: [ds, openai],
    // Host has two runnable providers and no policy.target, so resolved is null.
    resolved: null,
  };

  // Pure core overlay selects DeepSeek instead of unconfigured.
  const overlaid = applyLegacyConnectionFallback(hostStatus, 'conn-ds');
  assert.equal(overlaid.resolved?.connectionId, 'conn-ds');
  assert.equal(overlaid.resolved?.ready, true);
  assert.deepEqual(resolveRecordingTarget(hostStatus, false, 'conn-ds'), {
    kind: 'ready',
    basis: ds.basis,
  });

  // Production controller reads prefix + 'connection' during initialize() and routes to DeepSeek.
  const storage = makeMemoryStorage({
    'dictation:enabled': 'true',
    'dictation:connection': 'conn-ds',
  });
  const host = makeMockHost({ initialStatus: hostStatus });
  const prefs = createDictationPreferences({
    host,
    storage,
    signal: makeSignal,
    tr: (k) => k,
    extractMutationValue: (reply) => reply,
  });

  // Recording directly before manual initialize() must still carry forward conn-ds.
  const basis = await prefs.recordingConnection();
  assert.deepEqual(basis, ds.basis);
  assert.equal(prefs.resolved()?.connectionId, 'conn-ds');
  assert.equal(prefs.resolved()?.name, 'Official DeepSeek');
  assert.equal(storage.map.get('dictation:connection'), 'conn-ds');
});

test('Scenario 2: unavailable or missing legacy device connection fails closed and never falls back to another runnable provider', async () => {
  const openai = cloudChoice();
  const singleRunnableOpenAi = {
    connectionId: openai.basis.connectionId,
    name: openai.name,
    providerName: openai.providerName,
    basis: openai.basis,
    protocol: openai.defaultProtocol,
    model: openai.defaultModel,
    audioDestination: openai.audioDestination,
    endpointHost: openai.endpointHost,
    ready: true,
    blockedReason: null,
  };

  // Case 2a: saved DeepSeek connection was deleted/disabled; Host proposes OpenAI as single-runnable default.
  const missingStatus = {
    revision: 1,
    policy: { target: null, allowLoopback: false, language: null, prompt: null },
    choices: [openai],
    resolved: singleRunnableOpenAi,
  };
  assert.deepEqual(resolveRecordingTarget(missingStatus, false, 'conn-ds'), {
    kind: 'blocked',
    messageKey: 'The selected connection was removed. Choose another connection.',
  });

  const storageMissing = makeMemoryStorage({
    'dictation:enabled': 'true',
    'dictation:connection': 'conn-ds',
  });
  const hostMissing = makeMockHost({ initialStatus: missingStatus });
  const prefsMissing = createDictationPreferences({
    host: hostMissing,
    storage: storageMissing,
    signal: makeSignal,
    tr: (k) => k,
    extractMutationValue: (reply) => reply,
  });
  await assert.rejects(
    () => prefsMissing.recordingConnection(),
    /The selected connection was removed. Choose another connection./,
  );
  assert.equal(prefsMissing.resolved()?.connectionId, 'conn-ds');
  assert.equal(prefsMissing.resolved()?.ready, false);
  assert.equal(prefsMissing.resolved()?.blockedReason, 'connection_missing');

  // Case 2b: saved DeepSeek connection is present in choices but missing credential; OpenAI is ready.
  const unreadyDs = deepseekChoice({
    hasCredential: false,
    ready: false,
    blockedReason: 'missing_credential',
  });
  const blockedStatus = {
    revision: 1,
    policy: { target: null, allowLoopback: false, language: null, prompt: null },
    choices: [unreadyDs, openai],
    resolved: singleRunnableOpenAi,
  };
  assert.deepEqual(resolveRecordingTarget(blockedStatus, false, 'conn-ds'), {
    kind: 'blocked',
    messageKey: 'Add an API key for this connection in Models settings.',
  });

  const storageBlocked = makeMemoryStorage({
    'dictation:enabled': 'true',
    'dictation:connection': 'conn-ds',
  });
  const prefsBlocked = createDictationPreferences({
    host: makeMockHost({ initialStatus: blockedStatus }),
    storage: storageBlocked,
    signal: makeSignal,
    tr: (k) => k,
    extractMutationValue: (reply) => reply,
  });
  await assert.rejects(
    () => prefsBlocked.recordingConnection(),
    /Add an API key for this connection in Models settings./,
  );

  // Case 2c: legacy 'legacy' sentinel fails closed when env key is gone instead of routing to OpenAI.
  assert.deepEqual(resolveRecordingTarget(missingStatus, false, 'legacy'), {
    kind: 'blocked',
    messageKey: 'The selected transcription connection is unavailable.',
  });
  assert.deepEqual(resolveRecordingTarget(missingStatus, true, 'legacy'), {
    kind: 'legacy',
  });
});

test('Scenario 3: unrelated policy edits without policy.target preserve the legacy device key and selection', async () => {
  const ds = deepseekChoice();
  const local = loopbackChoice();
  const hostStatus = {
    revision: 1,
    policy: { target: null, allowLoopback: false, language: null, prompt: null },
    choices: [ds, local],
    resolved: {
      connectionId: ds.basis.connectionId,
      name: ds.name,
      providerName: ds.providerName,
      basis: ds.basis,
      protocol: ds.defaultProtocol,
      model: null,
      audioDestination: ds.audioDestination,
      endpointHost: ds.endpointHost,
      ready: true,
      blockedReason: null,
    },
  };

  const storage = makeMemoryStorage({
    'dictation:enabled': 'true',
    'dictation:connection': 'conn-ds',
  });
  const host = makeMockHost({ initialStatus: hostStatus });
  const prefs = createDictationPreferences({
    host,
    storage,
    signal: makeSignal,
    tr: (k) => k,
    extractMutationValue: (reply) => reply,
  });

  await prefs.refresh();

  // Toggle allowLoopback while policy.target is still null.
  const loopbackOutcome = await prefs.setAllowLoopback(true);
  assert.equal(loopbackOutcome?.committedRevision, 2);
  assert.equal(storage.removed.length, 0);
  assert.equal(storage.map.get('dictation:connection'), 'conn-ds');
  assert.equal(prefs.legacyConnection(), 'conn-ds');

  // Save language/prompt without setting target (no model field).
  const textOutcome = await prefs.saveTextFields({ language: 'zh', prompt: 'Maka' }, 2);
  assert.equal(textOutcome.kind, 'committed');
  assert.equal(storage.removed.length, 0);
  assert.equal(storage.map.get('dictation:connection'), 'conn-ds');
  assert.equal(prefs.resolved()?.connectionId, 'conn-ds');
  assert.deepEqual(await prefs.recordingConnection(), ds.basis);
});

test('Scenario 4: retiring the legacy device key happens only after Host records policy.target, never on rejected saves', async () => {
  const ds = deepseekChoice();
  const openai = cloudChoice();
  const hostStatus = {
    revision: 1,
    policy: { target: null, allowLoopback: false, language: null, prompt: null },
    choices: [ds, openai],
    resolved: null,
  };

  // Subcase 4a: rejected save must NOT remove the legacy device key.
  const storageRejected = makeMemoryStorage({
    'dictation:enabled': 'true',
    'dictation:connection': 'conn-ds',
  });
  const hostRejected = makeMockHost({
    initialStatus: hostStatus,
    commitHandler: () => ({ kind: 'rejected', reason: 'validation_failed' }),
  });
  const prefsRejected = createDictationPreferences({
    host: hostRejected,
    storage: storageRejected,
    signal: makeSignal,
    tr: (k) => k,
    extractMutationValue: (reply) => reply,
  });
  await prefsRejected.refresh();
  await prefsRejected.selectConnection('conn-openai');
  assert.equal(storageRejected.removed.length, 0);
  assert.equal(storageRejected.map.get('dictation:connection'), 'conn-ds');
  assert.deepEqual(await prefsRejected.recordingConnection(), ds.basis);

  // Subcase 4b: committed target selection retires the legacy device key and hands authority to Host.
  const storageCommitted = makeMemoryStorage({
    'dictation:enabled': 'true',
    'dictation:connection': 'conn-ds',
  });
  const hostCommitted = makeMockHost({ initialStatus: hostStatus });
  const prefsCommitted = createDictationPreferences({
    host: hostCommitted,
    storage: storageCommitted,
    signal: makeSignal,
    tr: (k) => k,
    extractMutationValue: (reply) => reply,
  });
  await prefsCommitted.refresh();
  assert.equal(prefsCommitted.resolved()?.connectionId, 'conn-ds');

  const selectOutcome = await prefsCommitted.selectConnection('conn-openai');
  assert.equal(selectOutcome?.committedRevision, 2);
  assert.deepEqual(storageCommitted.removed, ['dictation:connection']);
  assert.equal(storageCommitted.map.has('dictation:connection'), false);
  assert.equal(prefsCommitted.legacyConnection(), '');
  assert.deepEqual(await prefsCommitted.recordingConnection(), openai.basis);

  // Subcase 4c: refreshing a Host status that already carries policy.target retires the legacy key too.
  const storageFromHost = makeMemoryStorage({
    'dictation:enabled': 'true',
    'dictation:connection': 'conn-ds',
  });
  const hostAlreadyMigrated = makeMockHost({
    initialStatus: {
      revision: 3,
      policy: {
        target: {
          kind: 'connection',
          connectionId: 'conn-openai',
          protocol: 'openai_audio_transcriptions',
          model: 'gpt-4o-mini-transcribe',
        },
        allowLoopback: false,
        language: null,
        prompt: null,
      },
      choices: [ds, openai],
      resolved: {
        connectionId: 'conn-openai',
        name: openai.name,
        providerName: openai.providerName,
        basis: openai.basis,
        protocol: openai.defaultProtocol,
        model: openai.defaultModel,
        audioDestination: openai.audioDestination,
        endpointHost: openai.endpointHost,
        ready: true,
        blockedReason: null,
      },
    },
  });
  const prefsFromHost = createDictationPreferences({
    host: hostAlreadyMigrated,
    storage: storageFromHost,
    signal: makeSignal,
    tr: (k) => k,
    extractMutationValue: (reply) => reply,
  });
  const basis = await prefsFromHost.recordingConnection();
  assert.deepEqual(basis, openai.basis);
  assert.deepEqual(storageFromHost.removed, ['dictation:connection']);
  assert.equal(storageFromHost.map.has('dictation:connection'), false);
});

test('selectConnection refreshes stale cached choices so a newly created connection is selected', async () => {
  const ds = deepseekChoice();
  const local = loopbackChoice();
  const host = makeMockHost({
    initialStatus: {
      revision: 1,
      policy: {
        target: {
          kind: 'connection',
          connectionId: 'conn-ds',
          protocol: 'deepseek_tools_asr',
          model: null,
        },
        allowLoopback: false,
        language: null,
        prompt: null,
      },
      choices: [ds],
      resolved: null,
    },
  });
  const prefs = createDictationPreferences({
    host,
    storage: makeMemoryStorage({ 'dictation:enabled': 'true' }),
    signal: makeSignal,
    tr: (k) => k,
    extractMutationValue: (reply) => reply,
  });

  // Prime stale cache containing only DeepSeek.
  await prefs.refresh();
  assert.equal(prefs.choices().length, 1);

  // Another view creates conn-local in Host; cached choices in prefs do not yet contain it.
  host.status = {
    ...host.status,
    choices: [ds, local],
  };

  // selectConnection must re-fetch dictationStatus instead of silently returning null.
  const outcome = await prefs.selectConnection('conn-local');
  assert.equal(outcome?.committedRevision, 2);
  assert.equal(prefs.policy().target?.connectionId, 'conn-local');
});

test('revision sync notifies subscribers on commit and syncRevision advances revision monotonically', async () => {
  const ds = deepseekChoice();
  const host = makeMockHost({
    initialStatus: {
      revision: 2,
      policy: {
        target: {
          kind: 'connection',
          connectionId: 'conn-ds',
          protocol: 'deepseek_tools_asr',
          model: null,
        },
        allowLoopback: false,
        language: null,
        prompt: null,
      },
      choices: [ds],
      resolved: null,
    },
  });
  const prefs = createDictationPreferences({
    host,
    storage: makeMemoryStorage({ 'dictation:enabled': 'true' }),
    signal: makeSignal,
    tr: (k) => k,
    extractMutationValue: (reply) => reply,
  });
  const committed = [];
  const unsubscribe = prefs.subscribeCommittedRevision((rev) => committed.push(rev));

  await prefs.refresh();
  assert.equal(prefs.status()?.revision, 2);

  // Another settings page commits revision 4 -> syncRevision advances local status revision.
  host.status = { ...host.status, revision: 4 };
  prefs.syncRevision(4);
  prefs.syncRevision(3); // Never regresses.
  assert.equal(prefs.status()?.revision, 4);

  // Dictation commit targets revision 4 -> succeeds at revision 5 and notifies listeners.
  const outcome = await prefs.setAllowLoopback(true);
  assert.equal(outcome?.committedRevision, 5);
  assert.deepEqual(committed, [5]);

  unsubscribe();
  await prefs.setAllowLoopback(false);
  assert.deepEqual(committed, [5]);
});

test('refresh deduplicates concurrent in-flight queries and distinguishes load vs save errorKind', async () => {
  let queryCount = 0;
  let resolveQuery;
  const ds = deepseekChoice();
  const baseStatus = {
    revision: 1,
    policy: {
      target: {
        kind: 'connection',
        connectionId: 'conn-ds',
        protocol: 'deepseek_tools_asr',
        model: null,
      },
      allowLoopback: false,
      language: null,
      prompt: null,
    },
    choices: [ds],
    resolved: null,
  };
  let failNextQuery = false;
  const host = {
    dictationStoragePrefix: () => 'dictation:',
    legacyDictationKey: () => false,
    query: async () => {
      queryCount += 1;
      if (failNextQuery) throw new Error('network down');
      return new Promise((resolve) => {
        resolveQuery = () => resolve(structuredClone(baseStatus));
      });
    },
    settingsMutation: async () => {
      throw new Error('ipc write failed');
    },
  };
  const prefs = createDictationPreferences({
    host,
    storage: makeMemoryStorage({ 'dictation:enabled': 'true' }),
    signal: makeSignal,
    tr: (k) => k,
    extractMutationValue: (reply) => reply,
  });

  // Two concurrent refresh() calls share one IPC request.
  const p1 = prefs.refresh();
  const p2 = prefs.refresh();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(queryCount, 1);
  resolveQuery();
  await Promise.all([p1, p2]);
  assert.equal(prefs.errorKind(), null);

  // saveTextFields catches IPC rejection without throwing and marks errorKind = 'save'.
  const saveOutcome = await prefs.saveTextFields({ language: 'en', prompt: null }, 1);
  assert.equal(saveOutcome.kind, 'rejected');
  assert.equal(prefs.errorKind(), 'save');
  assert.match(prefs.error(), /ipc write failed/);

  // refresh failure marks errorKind = 'load'.
  failNextQuery = true;
  await assert.rejects(() => prefs.refresh({ force: true }), /network down/);
  assert.equal(prefs.errorKind(), 'load');
});

test('proprietary STT protocols support model/hints, placeholders, and labels', () => {
  assert.equal(protocolSupportsModelAndHints('deepseek_tools_asr'), false);
  assert.equal(protocolSupportsModelAndHints('openai_audio_transcriptions'), true);
  assert.equal(protocolSupportsModelAndHints('deepgram_listen_v1'), true);
  assert.equal(protocolSupportsModelAndHints('dashscope_asr'), true);
  assert.equal(protocolSupportsModelAndHints('volcengine_asr_flash'), true);

  assert.equal(defaultModelPlaceholder('deepgram_listen_v1'), 'nova-3');
  assert.equal(defaultModelPlaceholder('dashscope_asr'), 'qwen3-asr-flash');
  assert.equal(defaultModelPlaceholder('volcengine_asr_flash'), 'volc.bigasr.auc_turbo');
  assert.equal(defaultModelPlaceholder('openai_audio_transcriptions'), 'whisper-1');

  assert.equal(proprietaryProtocolLabelKey('deepgram_listen_v1'), 'Deepgram');
  assert.equal(proprietaryProtocolLabelKey('dashscope_asr'), 'DashScope');
  assert.equal(proprietaryProtocolLabelKey('volcengine_asr_flash'), 'Volcengine Doubao');
  assert.equal(proprietaryProtocolLabelKey('openai_audio_transcriptions'), null);

  const dgChoice = {
    name: 'Deepgram Prod',
    providerName: 'deepgram',
    basis: { connectionId: 'conn-dg', revision: 1 },
    supportedProtocols: ['deepgram_listen_v1'],
    defaultProtocol: 'deepgram_listen_v1',
    defaultModel: 'nova-3',
    audioDestination: 'remote_endpoint',
    endpointHost: 'api.deepgram.com',
    hasCredential: true,
    apiKeyRequired: true,
    ready: true,
    blockedReason: null,
  };
  assert.deepEqual(buildConnectionTarget(dgChoice), {
    kind: 'connection',
    connectionId: 'conn-dg',
    protocol: 'deepgram_listen_v1',
    model: 'nova-3',
  });
});

test('proprietary STT protocols echo saved model and save custom model without downgrading protocol', async () => {
  for (const [connId, providerName, protocol, initialModel, updatedModel, hostName] of [
    ['conn-dg', 'deepgram', 'deepgram_listen_v1', 'nova-3', 'nova-3-medical', 'api.deepgram.com'],
    [
      'conn-ds-cn',
      'alibaba-cn',
      'dashscope_asr',
      'qwen3-asr-flash',
      'qwen3-asr-flash-2025-09-08',
      'dashscope.aliyuncs.com',
    ],
    [
      'conn-volc',
      'volcengine-speech',
      'volcengine_asr_flash',
      'volc.bigasr.auc_turbo',
      'volc.bigasr.auc_custom',
      'openspeech.bytedance.com',
    ],
  ]) {
    const choice = {
      name: providerName,
      providerName,
      basis: { connectionId: connId, revision: 1 },
      supportedProtocols: [protocol],
      defaultProtocol: protocol,
      defaultModel: initialModel,
      audioDestination: 'remote_endpoint',
      endpointHost: hostName,
      hasCredential: true,
      apiKeyRequired: true,
      ready: true,
      blockedReason: null,
    };

    // (a) Unpinned single-choice resolved status echoes default model and promotes target with original protocol on save.
    let currentStatus = {
      revision: 1,
      policy: {
        target: null,
        allowLoopback: false,
        language: null,
        prompt: null,
      },
      choices: [choice],
      resolved: {
        connectionId: connId,
        name: providerName,
        providerName,
        basis: { connectionId: connId, revision: 1 },
        protocol,
        model: initialModel,
        audioDestination: 'remote_endpoint',
        endpointHost: hostName,
        ready: true,
        blockedReason: null,
      },
    };
    assert.equal(savedTextDraft(currentStatus).model, initialModel);

    const savedPolicies = [];
    const host = {
      dictationStoragePrefix: () => `prop-save-${connId}:`,
      legacyDictationKey: () => false,
      query: async () => structuredClone(currentStatus),
      settingsMutation: async (_ep, _method, input) => {
        savedPolicies.push(structuredClone(input.mutation.value));
        const nextPolicy = input.mutation.value;
        currentStatus = {
          ...currentStatus,
          revision: currentStatus.revision + 1,
          policy: nextPolicy,
          resolved: {
            ...currentStatus.resolved,
            protocol: nextPolicy.target.protocol,
            model: nextPolicy.target.model,
          },
        };
        return { reply: { kind: 'committed', revision: currentStatus.revision } };
      },
    };
    const prefs = createDictationPreferences({
      host,
      storage: makeMemoryStorage({ [`prop-save-${connId}:enabled`]: 'true' }),
      signal: makeSignal,
      tr: (k) => k,
      extractMutationValue: (reply) => reply,
    });
    await prefs.refresh({ force: true });
    const outcome1 = await prefs.saveTextFields(
      { model: updatedModel, language: 'zh', prompt: 'Maka' },
      1,
    );
    assert.equal(outcome1.kind, 'committed');
    assert.deepEqual(savedPolicies[0].target, {
      kind: 'connection',
      connectionId: connId,
      protocol,
      model: updatedModel,
    });
    assert.equal(savedTextDraft(prefs.status()).model, updatedModel);

    // (b) Editing an already pinned proprietary target preserves its protocol and updates model.
    const nextModel = `${updatedModel}-v2`;
    const outcome2 = await prefs.saveTextFields(
      { model: nextModel, language: 'zh', prompt: 'Maka' },
      2,
    );
    assert.equal(outcome2.kind, 'committed');
    assert.deepEqual(savedPolicies[1].target, {
      kind: 'connection',
      connectionId: connId,
      protocol,
      model: nextModel,
    });
    assert.equal(savedTextDraft(prefs.status()).model, nextModel);
  }
});

test('incompatible_model blocked reason from Host blocks recording with localized message', () => {
  assert.equal(defaultLanguagePlaceholder('volcengine_asr_flash'), 'zh-CN');
  assert.equal(defaultLanguagePlaceholder('deepgram_listen_v1'), 'en');
  assert.equal(defaultLanguagePlaceholder('dashscope_asr'), 'en');
  assert.equal(defaultLanguagePlaceholder('openai_audio_transcriptions'), 'en');
  assert.equal(
    blockedReasonMessageKey('incompatible_model'),
    'The selected model is not supported for batch dictation. Choose a batch-compatible model.',
  );

  for (const [connId, providerName, protocol, badModel, hostName] of [
    ['conn-dg', 'deepgram', 'deepgram_listen_v1', 'flux-general-en', 'api.deepgram.com'],
    ['conn-ds', 'alibaba-cn', 'dashscope_asr', 'paraformer-realtime-v2', 'dashscope.aliyuncs.com'],
    [
      'conn-volc',
      'volcengine-speech',
      'volcengine_asr_flash',
      'volc.bigasr.sauc.duration',
      'openspeech.bytedance.com',
    ],
  ]) {
    const hostBlocked = resolveRecordingTarget(
      {
        revision: 2,
        policy: {
          target: { kind: 'connection', connectionId: connId, protocol, model: badModel },
          allowLoopback: false,
          language: null,
          prompt: null,
        },
        choices: [],
        resolved: {
          connectionId: connId,
          name: providerName,
          providerName,
          basis: { connectionId: connId, revision: 1 },
          protocol,
          model: badModel,
          audioDestination: 'remote_endpoint',
          endpointHost: hostName,
          ready: false,
          blockedReason: 'incompatible_model',
        },
      },
      false,
    );
    assert.deepEqual(hostBlocked, {
      kind: 'blocked',
      messageKey:
        'The selected model is not supported for batch dictation. Choose a batch-compatible model.',
    });
  }
});

test('holdToDictate defaults to false and persists locally under the dictation storage prefix', async () => {
  const store = new Map();
  const storage = {
    async getItem(key) {
      return store.get(key) ?? null;
    },
    async setItem(key, value) {
      store.set(key, value);
    },
    async removeItem(key) {
      store.delete(key);
    },
  };
  const makePrefs = () =>
    createDictationPreferences({
      host: {
        dictationStoragePrefix: () => 'dict:',
        legacyDictationKey: () => false,
        query: async () => ({
          revision: 1,
          policy: { target: null, allowLoopback: false, language: null, prompt: null },
          choices: [],
          resolved: null,
        }),
        settingsMutation: async () => ({ reply: { kind: 'committed', revision: 2 } }),
      },
      storage,
      signal: makeSignal,
      tr: (k) => k,
      extractMutationValue: (reply) => reply,
    });

  const first = makePrefs();
  await first.initialize();
  assert.equal(first.holdToDictate(), false);

  await first.saveLocal('holdToDictate', 'true');
  assert.equal(first.holdToDictate(), true);
  assert.equal(store.get('dict:holdToDictate'), 'true');

  const reloaded = makePrefs();
  await reloaded.initialize();
  assert.equal(reloaded.holdToDictate(), true);
});

test('resolveRecordingTarget handles local_native mode fail-closed and never falls back to cloud', async () => {
  const cloud = cloudChoice();

  const missingAssetsStatus = {
    revision: 4,
    policy: {
      target: { kind: 'local_native', modelId: 'whisper-base-int8' },
      allowLoopback: false,
      language: 'zh',
      prompt: null,
    },
    choices: [cloud],
    resolved: null,
    localNative: {
      modelId: 'whisper-base-int8',
      ready: false,
      assetsReady: false,
      ortReady: false,
      blockedReason: 'local_assets_not_installed',
      detail: 'Missing local ASR assets',
    },
  };
  assert.deepEqual(resolveRecordingTarget(missingAssetsStatus, true, 'legacy'), {
    kind: 'blocked',
    messageKey: 'Download the local voice model below to use on-device dictation.',
  });

  const missingRuntimeStatus = {
    ...missingAssetsStatus,
    localNative: {
      modelId: 'whisper-base-int8',
      ready: false,
      assetsReady: true,
      ortReady: false,
      blockedReason: 'local_runtime_missing',
      detail: 'ONNX Runtime missing',
    },
  };
  assert.deepEqual(resolveRecordingTarget(missingRuntimeStatus, true, 'legacy'), {
    kind: 'blocked',
    messageKey: 'Install ONNX Runtime or configure ORT_DYLIB_PATH to use on-device dictation.',
  });

  const readyLocalStatus = {
    ...missingAssetsStatus,
    localNative: {
      modelId: 'whisper-base-int8',
      ready: true,
      assetsReady: true,
      ortReady: true,
      blockedReason: null,
      detail: null,
    },
  };
  assert.deepEqual(resolveRecordingTarget(readyLocalStatus, false), {
    kind: 'local_native',
    modelId: 'whisper-base-int8',
  });

  // selectLocalNative and selectConnectionMode commit exact targets via createDictationPreferences
  let serverStatus = {
    revision: 1,
    policy: { target: null, allowLoopback: false, language: null, prompt: null },
    choices: [cloud],
    resolved: null,
    localNative: readyLocalStatus.localNative,
  };
  const committed = [];
  const storage = makeMemoryStorage({ 'dictation:enabled': 'true' });
  const prefs = createDictationPreferences({
    host: {
      dictationStoragePrefix: () => 'dictation:',
      legacyDictationKey: () => false,
      query: async () => serverStatus,
      settingsMutation: async (_ep, _m, input) => {
        committed.push(input.mutation.value);
        serverStatus = {
          ...serverStatus,
          revision: serverStatus.revision + 1,
          policy: input.mutation.value,
          resolved:
            input.mutation.value.target?.kind === 'connection'
              ? {
                  connectionId: cloud.basis.connectionId,
                  name: cloud.name,
                  providerName: cloud.providerName,
                  basis: cloud.basis,
                  protocol: cloud.defaultProtocol,
                  model: cloud.defaultModel,
                  audioDestination: cloud.audioDestination,
                  endpointHost: cloud.endpointHost,
                  ready: true,
                  blockedReason: null,
                }
              : null,
        };
        return { reply: { kind: 'committed', revision: serverStatus.revision } };
      },
    },
    storage,
    signal: makeSignal,
    tr: (k) => k,
    extractMutationValue: (reply) => reply,
  });

  await prefs.initialize();
  await prefs.selectLocalNative();
  assert.deepEqual(committed[0].target, {
    kind: 'local_native',
    modelId: 'whisper-base-int8',
  });
  const recording = await prefs.recordingConnection();
  assert.deepEqual(recording, { localNative: true, modelId: 'whisper-base-int8' });

  await prefs.selectConnectionMode();
  assert.equal(committed[1].target.kind, 'connection');
  assert.equal(committed[1].target.connectionId, 'conn-openai');
});

test('createVoiceAssetsController uses beginSetting for install/cancel, checks remove receipts, preserves mutation errors, and deduplicates polls', async () => {
  const verifyCalls = [];
  let pendingQuery1Resolve = null;
  let pendingQuery2Resolve = null;
  let queryCount = 0;

  const makeStatus = (totalDiskBytes, state = 'not_installed') => ({
    assetsDir: '/tmp/voice',
    totalDiskBytes,
    installedBytes: totalDiskBytes,
    stagingBytes: 0,
    ortRuntime: {
      state: 'configured',
      ready: true,
      loaded: false,
      source: 'asset',
      managedAssetId: 'onnxruntime',
      detail: null,
    },
    localAsr: {
      modelId: 'whisper-base-int8',
      ready: state === 'installed',
      assetsReady: state === 'installed',
      ortReady: true,
      blockedReason: state === 'installed' ? null : 'local_assets_not_installed',
      detail: null,
    },
    assets: [
      {
        id: 'onnxruntime',
        kind: 'onnx_runtime',
        displayName: 'ONNX Runtime',
        version: '1.22.0',
        license: 'MIT',
        expectedBytes: 33481272,
        installedBytes: state === 'installed' ? 33481272 : 0,
        downloadedBytes: state === 'installed' ? 33481272 : 0,
        state,
        verified: state === 'installed',
        error: null,
      },
    ],
  });

  // 1. Mutation error from beginSetting is NOT swallowed when post-mutation refresh succeeds, and verify is false on failure
  const ctrl1 = createVoiceAssetsController({
    host: {
      query: async (_ep, _m, input) => {
        verifyCalls.push(input.verify);
        return makeStatus(0, 'not_installed');
      },
      beginSetting: async () => {
        throw new Error('checksum mismatch on upstream');
      },
      settingsMutation: async () => ({}),
    },
    signal: makeSignal,
  });
  await ctrl1.install('whisper-base-int8');
  assert.equal(ctrl1.mutationError(), 'checksum mismatch on upstream');
  assert.equal(ctrl1.displayError(), 'checksum mismatch on upstream');
  assert.equal(ctrl1.loadError(), '');
  assert.deepEqual(verifyCalls, [false]);
  // Subsequent successful refresh must STILL preserve mutationError
  await ctrl1.refresh({ verify: false, force: true });
  assert.equal(ctrl1.mutationError(), 'checksum mismatch on upstream');
  ctrl1.clearMutationError();
  assert.equal(ctrl1.displayError(), '');

  // 2. Cancel cancels the original beginSetting mutation directly (no second settingsMutation),
  //    keeps installingId + cancellingId locked until final receipt settles, and uses verify: false
  const verifyCalls2 = [];
  let cancelInvocations = 0;
  let mutationCalls2 = 0;
  let resolveNextEvent = null;
  const ctrl2 = createVoiceAssetsController({
    host: {
      query: async (_ep, _m, input) => {
        verifyCalls2.push(input.verify);
        return makeStatus(0, 'downloading');
      },
      beginSetting: async (_ep, method) => {
        assert.equal(method, 'voiceAssetInstall');
        return {
          operationId: 'op-install-1',
          cancel() {
            cancelInvocations += 1;
          },
          next() {
            return new Promise((resolve) => {
              resolveNextEvent = resolve;
            });
          },
        };
      },
      settingsMutation: async () => {
        mutationCalls2 += 1;
        return {};
      },
    },
    signal: makeSignal,
  });

  const installPromise = ctrl2.install('whisper-base-int8');
  await Promise.resolve();
  assert.equal(ctrl2.installingId(), 'whisper-base-int8');
  assert.equal(ctrl2.mutating(), true);

  await ctrl2.cancel('whisper-base-int8');
  assert.equal(cancelInvocations, 1, 'cancel must cancel the original beginSetting call');
  assert.equal(mutationCalls2, 0, 'cancel must not invoke a second settingsMutation');
  assert.equal(ctrl2.cancellingId(), 'whisper-base-int8');
  assert.equal(ctrl2.installingId(), 'whisper-base-int8');
  assert.equal(ctrl2.mutating(), true);

  resolveNextEvent({
    kind: 'finished',
    reply: { assetId: 'whisper-base-int8', status: 'cancelled', freedBytes: 0, message: null },
    cleanupError: null,
  });
  await installPromise;
  assert.equal(ctrl2.installingId(), null);
  assert.equal(ctrl2.cancellingId(), null);
  assert.equal(ctrl2.mutating(), false);
  // Cancelled install must NOT trigger expensive verify: true
  assert.deepEqual(verifyCalls2, [false]);

  // 3. Successful beginSetting install (progress -> finished installed) triggers verify: true
  const verifyCalls3 = [];
  const ctrl3 = createVoiceAssetsController({
    host: {
      query: async (_ep, _m, input) => {
        verifyCalls3.push(input.verify);
        return makeStatus(33481272, 'installed');
      },
      beginSetting: async () => {
        const events = [
          { kind: 'progress', value: { downloadedBytes: 1024 } },
          {
            kind: 'finished',
            reply: { assetId: 'onnxruntime', status: 'installed', freedBytes: 0, message: null },
            cleanupError: null,
          },
        ];
        return {
          operationId: 'op-install-2',
          cancel() {},
          async next() {
            return events.shift() ?? null;
          },
        };
      },
      settingsMutation: async () => ({
        reply: { kind: 'failed', message: 'disk busy' },
      }),
    },
    signal: makeSignal,
    extractMutationValue: (reply) => {
      if (reply && typeof reply === 'object' && reply.kind === 'failed') {
        throw new Error(reply.message);
      }
      return reply;
    },
  });
  await ctrl3.install('onnxruntime');
  assert.deepEqual(verifyCalls3, [true]);

  // 3b. Resolved remove() promise carrying a failed OperationReply must surface via settingsValue
  await ctrl3.remove('onnxruntime');
  assert.equal(ctrl3.mutationError(), 'disk busy');
  assert.equal(ctrl3.displayError(), 'disk busy');

  // 4. Overlapping poll refresh deduplicates inFlight and newer forced refresh ignores stale earlier response
  const ctrl4 = createVoiceAssetsController({
    host: {
      query: async () => {
        queryCount += 1;
        const idx = queryCount;
        return new Promise((resolve) => {
          if (idx === 1) pendingQuery1Resolve = resolve;
          else pendingQuery2Resolve = resolve;
        });
      },
      beginSetting: async () => {
        throw new Error('unused');
      },
      settingsMutation: async () => ({}),
    },
    signal: makeSignal,
  });

  const p1a = ctrl4.refresh({ verify: false });
  const p1b = ctrl4.refresh({ verify: false });
  assert.equal(queryCount, 1, 'overlapping non-forced poll must deduplicate');
  assert.equal(p1a, p1b);

  // Forced newer refresh starts request #2 and resolves first with newer snapshot (disk=999)
  const p2 = ctrl4.refresh({ verify: false, force: true });
  assert.equal(queryCount, 2);
  pendingQuery2Resolve(makeStatus(999, 'installed'));
  await p2;
  assert.equal(ctrl4.status().totalDiskBytes, 999);

  // Stale request #1 finishes later with older snapshot (disk=111) — must NOT overwrite 999!
  pendingQuery1Resolve(makeStatus(111, 'not_installed'));
  await p1a;
  assert.equal(ctrl4.status().totalDiskBytes, 999);
});

test('summarizeVoiceAssetGroup reports partial bundles with retained size so users can clean up', () => {
  const partial = summarizeVoiceAssetGroup([
    {
      id: 'whisper-base-int8-encoder',
      kind: 'asr_model',
      displayName: 'Whisper Base INT8 Encoder',
      version: 'v1',
      license: 'MIT',
      expectedBytes: 29120534,
      installedBytes: 29120534,
      downloadedBytes: 29120534,
      state: 'installed',
      verified: true,
      error: null,
    },
    {
      id: 'whisper-base-int8-decoder',
      kind: 'asr_model',
      displayName: 'Whisper Base INT8 Decoder',
      version: 'v1',
      license: 'MIT',
      expectedBytes: 130672026,
      installedBytes: 130672026,
      downloadedBytes: 130672026,
      state: 'installed',
      verified: true,
      error: null,
    },
    {
      id: 'whisper-base-int8-tokens',
      kind: 'asr_model',
      displayName: 'Whisper Base Tokens',
      version: 'v1',
      license: 'MIT',
      expectedBytes: 816730,
      installedBytes: 0,
      downloadedBytes: 0,
      state: 'not_installed',
      verified: false,
      error: null,
    },
  ]);
  assert.equal(partial.state, 'partial');
  assert.equal(partial.installedBytes, 159792560);
  assert.equal(partial.verified, false);
});

test('createVoiceAssetsController integrates SettingsOperations busy fence, cancellation, and recovery', async () => {
  const makeStatus = (bytes) => ({
    assetsDir: '/tmp/voice-assets',
    totalDiskBytes: bytes,
    installedBytes: bytes,
    stagingBytes: 0,
    ortRuntime: {
      state: 'configured',
      ready: true,
      loaded: false,
      source: 'asset',
      managedAssetId: 'onnxruntime',
      detail: null,
    },
    localAsr: {
      modelId: 'whisper-base-int8',
      ready: bytes > 0,
      assetsReady: bytes > 0,
      ortReady: true,
      blockedReason: bytes > 0 ? null : 'local_assets_not_installed',
      detail: null,
    },
    assets: [],
  });

  let opsBusy = false;
  let opsPending = [];
  let opsPendingKnown = false;
  const recoveredListeners = new Set();
  const recoveryErrorListeners = new Set();
  let runCalls = 0;

  const operations = {
    busy: () => opsBusy,
    pending: () => opsPending,
    pendingKnown: () => opsPendingKnown,
    run: async (work) => {
      if (opsBusy || !opsPendingKnown || opsPending.length > 0) return;
      runCalls += 1;
      opsBusy = true;
      try {
        await work();
      } finally {
        opsBusy = false;
      }
    },
    onRecovered: (listener) => {
      recoveredListeners.add(listener);
      return () => recoveredListeners.delete(listener);
    },
    onRecoveryError: (listener) => {
      recoveryErrorListeners.add(listener);
      return () => recoveryErrorListeners.delete(listener);
    },
  };

  let externalBusyFlag = false;
  let queryCalls = 0;
  let afterMutationCalls = 0;
  let releaseMutation = null;
  let cancelledOriginal = 0;
  let removeCalls = 0;

  const host = {
    async query() {
      queryCalls += 1;
      return makeStatus(queryCalls * 100);
    },
    async beginSetting() {
      return {
        async next() {
          return await new Promise((resolve) => {
            releaseMutation = resolve;
          });
        },
        cancel() {
          cancelledOriginal += 1;
          releaseMutation?.({
            kind: 'finished',
            reply: {
              assetId: 'whisper-base-int8',
              status: 'cancelled',
              bytesOnDisk: 100,
              message: null,
            },
            cleanupError: null,
          });
        },
      };
    },
    async settingsMutation() {
      removeCalls += 1;
      return {
        reply: { assetId: 'whisper-base-int8', status: 'removed', bytesOnDisk: 0, message: null },
      };
    },
  };

  const ctrl = createVoiceAssetsController({
    host,
    signal: makeSignal,
    operations,
    externalBusy: () => externalBusyFlag,
    onAfterMutation: () => {
      afterMutationCalls += 1;
    },
  });

  // Blocked while pendingKnown is false.
  assert.equal(ctrl.blocked(), true);
  await ctrl.install('whisper-base-int8');
  assert.equal(runCalls, 0);

  // Blocked while unrecovered pending operations exist.
  opsPendingKnown = true;
  opsPending = [{ id: 'op-1', endpoint: 'settings', method: 'voiceAssetInstall' }];
  assert.equal(ctrl.blocked(), true);
  await ctrl.remove('whisper-base-int8');
  assert.equal(removeCalls, 0);

  // Recovery completes: onRecovered refreshes assets and onAfterMutation, and clears pending.
  opsPending = [];
  for (const listener of recoveredListeners) {
    await listener({ endpoint: 'settings', method: 'voiceAssetInstall' }, { status: 'installed' });
  }
  await Promise.resolve();
  assert.equal(queryCalls, 1);
  assert.equal(afterMutationCalls, 1);
  assert.equal(ctrl.blocked(), false);

  // External busy (e.g. dictation policy save) blocks asset mutations.
  externalBusyFlag = true;
  assert.equal(ctrl.blocked(), true);
  await ctrl.remove('whisper-base-int8');
  assert.equal(removeCalls, 0);
  externalBusyFlag = false;

  // Starting install acquires operations.run(), sets operations.busy() === true so
  // conflicting writes are gated, while cancel() still works on the original Call!
  const installPromise = ctrl.install('whisper-base-int8');
  await Promise.resolve();
  assert.equal(operations.busy(), true);
  assert.equal(ctrl.blocked(), true);
  assert.equal(ctrl.canCancel('whisper-base-int8'), true);
  assert.equal(ctrl.canCancel('onnxruntime'), false);

  // A conflicting remove during install is rejected without touching host.
  await ctrl.remove('onnxruntime');
  assert.equal(removeCalls, 0);

  // Cancel cancels the original Call immediately and settles operations.busy() back to false.
  await ctrl.cancel('whisper-base-int8');
  assert.equal(cancelledOriginal, 1);
  await installPromise;
  assert.equal(operations.busy(), false);
  assert.equal(ctrl.blocked(), false);
  assert.equal(ctrl.mutationError(), '');

  // Recovery error for voiceAssetRemove surfaces in mutationError.
  for (const listener of recoveryErrorListeners) {
    listener(new Error('Disk busy during recovery'), {
      endpoint: 'settings',
      method: 'voiceAssetRemove',
    });
  }
  assert.equal(ctrl.mutationError(), 'Disk busy during recovery');

  ctrl.dispose();
  assert.equal(recoveredListeners.size, 0);
  assert.equal(recoveryErrorListeners.size, 0);
});

test('createVoiceAssetsController runs in background mode and survives page detach/reattach until cancelled', async () => {
  const runOptions = [];
  let opsBusy = false;
  let releaseInstall = null;
  let cancelCount = 0;
  let removeCount = 0;

  const makeOps = () => ({
    busy: () => opsBusy,
    pending: () => [],
    pendingKnown: () => true,
    run: async (work, options) => {
      runOptions.push(options ?? null);
      if (opsBusy) return;
      opsBusy = true;
      try {
        await work();
      } finally {
        opsBusy = false;
      }
    },
  });

  const host = {
    async query() {
      return {
        assetsDir: '/tmp/voice-assets',
        totalDiskBytes: 0,
        installedBytes: 0,
        stagingBytes: 0,
        ortRuntime: {
          state: 'configured',
          ready: true,
          loaded: false,
          source: 'asset',
          managedAssetId: 'onnxruntime',
          detail: null,
        },
        localAsr: {
          modelId: 'whisper-base-int8',
          ready: false,
          assetsReady: false,
          ortReady: true,
          blockedReason: 'local_assets_not_installed',
          detail: null,
        },
        assets: [],
      };
    },
    async beginSetting() {
      return {
        async next() {
          return await new Promise((resolve) => {
            releaseInstall = resolve;
          });
        },
        cancel() {
          cancelCount += 1;
          releaseInstall?.({
            kind: 'finished',
            reply: {
              assetId: 'whisper-base-int8',
              status: 'cancelled',
              freedBytes: 0,
              message: 'Download cancelled',
            },
            cleanupError: null,
          });
        },
      };
    },
    async settingsMutation() {
      removeCount += 1;
      return {
        reply: { assetId: 'whisper-base-int8', status: 'removed', freedBytes: 0, message: null },
      };
    },
  };

  const shared = createVoiceAssetsController({ host, signal: makeSignal });
  const page1Polling = [];
  const detach1 = shared.attach({
    operations: makeOps(),
    onDownloadingChange: (active) => page1Polling.push(active),
  });

  const installPromise = shared.install('whisper-base-int8');
  await Promise.resolve();
  assert.deepEqual(runOptions[0], { background: true });
  assert.equal(opsBusy, true);
  assert.equal(shared.canCancel('whisper-base-int8'), true);
  assert.equal(page1Polling.at(-1), true);

  // Page 1 unmounts mid-download: stops page1 polling without cancelling original Call.
  detach1();
  assert.equal(page1Polling.at(-1), false);
  assert.equal(cancelCount, 0);
  assert.equal(opsBusy, true);

  // Page 2 mounts later with fresh operations owner: immediately resumes polling & Cancel.
  const page2Polling = [];
  const ops2 = makeOps();
  const detach2 = shared.attach({
    operations: ops2,
    onDownloadingChange: (active) => page2Polling.push(active),
  });
  assert.equal(page2Polling.at(-1), true);
  assert.equal(shared.installingId(), 'whisper-base-int8');
  assert.equal(shared.canCancel('whisper-base-int8'), true);

  // Cancel settles the original Call and releases busy fence for subsequent writes.
  await shared.cancel('whisper-base-int8');
  await installPromise;
  assert.equal(cancelCount, 1);
  assert.equal(opsBusy, false);

  await shared.remove('whisper-base-int8');
  assert.equal(removeCount, 1);
  assert.deepEqual(runOptions[1], { background: true });

  detach2();
  shared.dispose();
});

test('parsePolishDictionaryTerms splits strictly by line, preserves commas losslessly, and enforces limits', () => {
  const parsed = parsePolishDictionaryTerms(
    '  ACME, Inc.  \nQwen3-ASR\nACME, Inc.\n\n  AppKit, UIKit  \r\n  TypeScript  ',
  );
  assert.equal(parsed.errorKey, null);
  assert.deepEqual(parsed.terms, ['ACME, Inc.', 'Qwen3-ASR', 'AppKit, UIKit', 'TypeScript']);
  const formatted = formatPolishDictionaryTerms(parsed.terms);
  assert.equal(formatted, 'ACME, Inc.\nQwen3-ASR\nAppKit, UIKit\nTypeScript');
  assert.deepEqual(parsePolishDictionaryTerms(formatted).terms, parsed.terms);
  assert.equal(isPolishDictionaryDirty(formatted, formatted), false);

  // 200 valid terms containing commas must stay within limit and report clean.
  const maxCommaTerms = Array.from(
    { length: MAX_DICTATION_POLISH_DICTIONARY_TERMS },
    (_, i) => `Corp ${i}, Inc.`,
  ).join('\n');
  const parsedMaxComma = parsePolishDictionaryTerms(maxCommaTerms);
  assert.equal(parsedMaxComma.errorKey, null);
  assert.equal(parsedMaxComma.terms.length, MAX_DICTATION_POLISH_DICTIONARY_TERMS);
  assert.equal(isPolishDictionaryDirty(maxCommaTerms, maxCommaTerms), false);

  const overChar = parsePolishDictionaryTerms('a'.repeat(MAX_DICTATION_POLISH_TERM_CHARS + 1));
  assert.equal(overChar.errorKey, 'Each dictionary term can be at most 64 characters.');

  const maxTerms = Array.from(
    { length: MAX_DICTATION_POLISH_DICTIONARY_TERMS },
    (_, i) => `term-${i}`,
  ).join('\n');
  assert.equal(parsePolishDictionaryTerms(maxTerms).errorKey, null);
  const tooMany = Array.from(
    { length: MAX_DICTATION_POLISH_DICTIONARY_TERMS + 1 },
    (_, i) => `term-${i}`,
  ).join('\n');
  assert.equal(
    parsePolishDictionaryTerms(tooMany).errorKey,
    'You can add up to 200 dictionary terms.',
  );

  const control = parsePolishDictionaryTerms('Maka\u0007Bad');
  assert.equal(control.errorKey, 'Dictionary terms cannot contain control characters.');
});

test('polish model encoding, normalization, and dictionary dirty detection round-trip cleanly', () => {
  assert.equal(encodePolishModelChoice(null, null), POLISH_DEFAULT_MODEL_VALUE);
  assert.deepEqual(decodePolishModelChoice(POLISH_DEFAULT_MODEL_VALUE), {
    connectionId: null,
    modelId: null,
  });

  const encoded = encodePolishModelChoice('conn-fast', 'gpt-4o-mini');
  assert.deepEqual(decodePolishModelChoice(encoded), {
    connectionId: 'conn-fast',
    modelId: 'gpt-4o-mini',
  });
  assert.deepEqual(decodePolishModelChoice('not-json'), {
    connectionId: null,
    modelId: null,
  });

  // Unpaired connectionId without modelId normalizes to both null and default disabled.
  assert.deepEqual(
    normalizeDictationPolishPolicy({
      enabled: false,
      connectionId: 'conn-only',
      modelId: null,
      dictionaryTerms: ['  Maka ', '', 'Maka'],
    }),
    {
      enabled: false,
      connectionId: null,
      modelId: null,
      dictionaryTerms: ['Maka'],
    },
  );

  const saved = savedPolishDictionaryDraft({
    revision: 1,
    policy: {
      target: null,
      allowLoopback: false,
      language: null,
      prompt: null,
      polish: {
        enabled: true,
        connectionId: null,
        modelId: null,
        dictionaryTerms: ['Maka', 'NSH'],
      },
    },
    choices: [],
    resolved: null,
  });
  assert.equal(saved, 'Maka\nNSH');
  assert.equal(isPolishDictionaryDirty('  Maka \n NSH  ', saved), false);
  assert.equal(isPolishDictionaryDirty('Maka, NSH', saved), true);
  assert.equal(isPolishDictionaryDirty('Maka\nNSH\nAppKit', saved), true);
});

test('createDictationPreferences persists polish settings and fails open on polishTranscript errors', async () => {
  let serverStatus = {
    revision: 1,
    policy: { target: null, allowLoopback: false, language: null, prompt: null },
    choices: [cloudChoice()],
    resolved: null,
  };
  let polishReply = {
    text: '请帮我运行 Maka 测试。',
    rawText: '呃 请帮我运行 maka 测试',
    polished: true,
  };
  let failPolish = false;
  let polishMutationCalls = 0;

  const prefs = createDictationPreferences({
    host: {
      dictationStoragePrefix: () => 'dictation:',
      legacyDictationKey: () => false,
      query: async () => serverStatus,
      mutation: async (endpoint, method, input) => {
        assert.equal(endpoint, 'agent');
        assert.equal(method, 'polishDictation');
        assert.equal(typeof input?.rawText, 'string');
        polishMutationCalls += 1;
        if (failPolish) throw new Error('network down');
        return { operationId: 'op-polish', reply: polishReply };
      },
      settingsMutation: async (_ep, _m, input) => {
        serverStatus = {
          ...serverStatus,
          revision: serverStatus.revision + 1,
          policy: input.mutation.value,
        };
        return { reply: { kind: 'committed', revision: serverStatus.revision } };
      },
    },
    storage: makeMemoryStorage({ 'dictation:enabled': 'true' }),
    signal: makeSignal,
    tr: (k) => k,
    extractMutationValue: (reply) => reply,
  });

  await prefs.initialize();
  await prefs.refresh({ force: true });

  // Disabled by default: bypasses RPC completely and returns raw text.
  const bypassed = await prefs.polishTranscript('呃 保持原样');
  assert.deepEqual(bypassed, { text: '呃 保持原样', rawText: '呃 保持原样', polished: false });
  assert.equal(polishMutationCalls, 0);

  // Enable polish, choose model, and save dictionary terms.
  await prefs.setPolishEnabled(true);
  await prefs.setPolishModel({ connectionId: 'conn-fast', modelId: 'gpt-4o-mini' });
  const saveRes = await prefs.saveTextFields(
    { language: null, prompt: null, polishDictionaryTerms: ['Maka', 'Qwen3-ASR'] },
    serverStatus.revision,
  );
  assert.equal(saveRes.kind, 'committed');
  assert.deepEqual(serverStatus.policy.polish, {
    enabled: true,
    connectionId: 'conn-fast',
    modelId: 'gpt-4o-mini',
    dictionaryTerms: ['Maka', 'Qwen3-ASR'],
  });

  // One-click enablePolishWithModel commits { enabled: true, connectionId, modelId } atomically in one write.
  await prefs.setPolishEnabled(false);
  const revBeforeAtomic = serverStatus.revision;
  const atomicOutcome = await prefs.enablePolishWithModel({
    connectionId: 'conn-builtin-local',
    modelId: 'qwen3-0.6b-q4km',
  });
  assert.equal(atomicOutcome?.committedRevision, revBeforeAtomic + 1);
  assert.equal(serverStatus.revision, revBeforeAtomic + 1);
  assert.deepEqual(serverStatus.policy.polish, {
    enabled: true,
    connectionId: 'conn-builtin-local',
    modelId: 'qwen3-0.6b-q4km',
    dictionaryTerms: ['Maka', 'Qwen3-ASR'],
  });

  // Enabled polish succeeds and returns { text, rawText, polished: true }.
  const okRes = await prefs.polishTranscript('呃 请帮我运行 maka 测试');
  assert.deepEqual(okRes, polishReply);
  assert.equal(polishMutationCalls, 1);

  // IPC error fails open with rawText and polished: false.
  failPolish = true;
  const errRes = await prefs.polishTranscript('呃 断网了别丢字');
  assert.deepEqual(errRes, {
    text: '呃 断网了别丢字',
    rawText: '呃 断网了别丢字',
    polished: false,
  });

  // Empty polished response also fails open.
  failPolish = false;
  polishReply = { text: '   ', rawText: 'raw', polished: true };
  const emptyRes = await prefs.polishTranscript('raw');
  assert.deepEqual(emptyRes, { text: 'raw', rawText: 'raw', polished: false });
});

test('applyPolishedSpan replaces only untouched raw span so Cmd+Z reverts to rawText without clobbering edits', async () => {
  const calls = [];
  const editor = {
    async replaceRange(args) {
      calls.push(args);
      return args.expectedText === 'Hello 呃 world!';
    },
  };

  // Happy path: replaces [6, 13) ("呃 world") with "World." against expectedText "Hello 呃 world!".
  const applied = await applyPolishedSpan(
    editor,
    'Hello !',
    { start: 6, end: 6 },
    '呃 world',
    'World.',
    () => true,
  );
  assert.equal(applied, true);
  assert.deepEqual(calls[0], {
    start: 6,
    end: 13,
    expectedText: 'Hello 呃 world!',
    expectedSelection: { start: 13, end: 13 },
    text: 'World.',
  });

  // No-op when text is unchanged or inactive.
  assert.equal(
    await applyPolishedSpan(editor, 'Hello !', { start: 6, end: 6 }, 'same', 'same', () => true),
    false,
  );
  assert.equal(
    await applyPolishedSpan(editor, 'Hello !', { start: 6, end: 6 }, 'raw', 'clean', () => false),
    false,
  );

  // Stale async polish from an earlier recording generation must not write back
  // once a new recording starts or cancels on the same composer id.
  const epochs = createPolishEpochTracker();
  const epoch1 = epochs.bump('composer-1');
  assert.equal(epochs.isCurrent('composer-1', epoch1), true);
  // Simulate starting a new recording on the same composer id while polish #1 is in flight.
  const epoch2 = epochs.bump('composer-1');
  assert.equal(epochs.isCurrent('composer-1', epoch1), false);
  assert.equal(epochs.isCurrent('composer-1', epoch2), true);
  const callsBefore = calls.length;
  const staleApplied = await applyPolishedSpan(
    editor,
    'Hello !',
    { start: 6, end: 6 },
    '呃 world',
    'World.',
    () => epochs.isCurrent('composer-1', epoch1),
  );
  assert.equal(staleApplied, false);
  assert.equal(calls.length, callsBefore);
});

test('shouldPolishDictationOnFinish runs only on editable drafts with isolated undo support', () => {
  assert.equal(shouldPolishDictationOnFinish(false, true), true);
  assert.equal(shouldPolishDictationOnFinish(true, true), false);
  assert.equal(shouldPolishDictationOnFinish(false, false), false);
  assert.equal(shouldPolishDictationOnFinish(true, false), false);
  assert.equal(shouldPolishDictationOnFinish(false), false);
});

test('createPolishEpochTracker bounds tracked composers and clears idle entries', () => {
  const tracker = createPolishEpochTracker(2);
  const a1 = tracker.bump('a');
  const b1 = tracker.bump('b');
  assert.equal(tracker.size(), 2);
  assert.equal(tracker.isCurrent('a', a1), true);
  assert.equal(tracker.isCurrent('b', b1), true);

  // Inserting a third key evicts the oldest entry ('a') while keeping size bounded at 2.
  const c1 = tracker.bump('c');
  assert.equal(tracker.size(), 2);
  assert.equal(tracker.isCurrent('a', a1), false);
  assert.equal(tracker.isCurrent('b', b1), true);
  assert.equal(tracker.isCurrent('c', c1), true);

  tracker.clear('b');
  assert.equal(tracker.size(), 1);
  assert.equal(tracker.isCurrent('b', b1), false);
  assert.equal(tracker.isCurrent('c', c1), true);
});

test('Qwen3-ASR tier helpers resolve model ID, bundle states, and cross-platform acceleration modes', () => {
  assert.equal(selectedLocalVoiceModelId(null), 'whisper-base-int8');
  assert.equal(
    selectedLocalVoiceModelId({ kind: 'local_native', modelId: QWEN3_ASR_LOCAL_VOICE_MODEL_ID }),
    'qwen3-asr-0.6b-q8',
  );

  const qwenAssets = QWEN3_ASR_BUNDLE_IDS.map((id, idx) => ({
    id,
    kind: 'asr_model',
    displayName: id,
    version: 'qwen3-asr-0.6b-5eb14417',
    license: 'Apache-2.0',
    expectedBytes: 1000,
    installedBytes: idx === 0 ? 1000 : 0,
    downloadedBytes: idx === 0 ? 1000 : 0,
    state: idx === 0 ? 'installed' : 'not_installed',
    verified: idx === 0,
    error: null,
  }));
  assert.equal(hasQwen3AsrAssets({ assets: qwenAssets }), true);
  assert.equal(hasQwen3AsrAssets({ assets: [] }), false);

  const partial = summarizeVoiceAssetGroup(qwenAssets);
  assert.equal(partial.state, 'partial');
  assert.equal(partial.installedBytes, 1000);

  const readyStatus = {
    revision: 3,
    policy: {
      target: { kind: 'local_native', modelId: QWEN3_ASR_LOCAL_VOICE_MODEL_ID },
      allowLoopback: false,
      language: null,
      prompt: null,
    },
    choices: [],
    resolved: null,
    localNative: {
      modelId: QWEN3_ASR_LOCAL_VOICE_MODEL_ID,
      ready: true,
      assetsReady: true,
      ortReady: false,
      blockedReason: null,
      detail: null,
    },
  };
  assert.deepEqual(resolveRecordingTarget(readyStatus, false), {
    kind: 'local_native',
    modelId: 'qwen3-asr-0.6b-q8',
  });

  const missingAssetsStatus = {
    ...readyStatus,
    localNative: {
      ...readyStatus.localNative,
      ready: false,
      assetsReady: false,
      blockedReason: 'local_assets_not_installed',
      detail: 'Missing required Qwen3-ASR assets',
    },
  };
  assert.deepEqual(resolveRecordingTarget(missingAssetsStatus, false), {
    kind: 'blocked',
    messageKey: 'Download the local voice model below to use on-device dictation.',
  });

  // Cross-platform Qwen3-ASR acceleration mode differentiation (Apple Silicon Metal vs CPU)
  assert.equal(
    resolveQwen3Acceleration({ qwen3Acceleration: 'metal', assets: qwenAssets }),
    'metal',
  );
  assert.equal(resolveQwen3Acceleration({ qwen3Acceleration: 'cpu', assets: qwenAssets }), 'cpu');
  assert.equal(resolveQwen3Acceleration({ assets: qwenAssets }), 'cpu');
  assert.equal(resolveQwen3Acceleration(null), 'cpu');

  assert.equal(
    qwen3ModelOptionTitleKey('metal'),
    'Qwen3-ASR 0.6B (Apple Silicon GPU · High quality)',
  );
  assert.equal(qwen3ModelOptionTitleKey('cpu'), 'Qwen3-ASR 0.6B (CPU · High quality, slower)');
  assert.equal(
    qwen3ModelDescriptionKey('metal'),
    'High-quality offline recognition accelerated by Apple Silicon Metal GPU.',
  );
  assert.equal(
    qwen3ModelDescriptionKey('cpu'),
    'High-quality cross-platform CPU offline recognition. Slower on CPU; 8+ cores recommended.',
  );
  assert.equal(
    qwen3AssetDescriptionKey('metal', true),
    'Apple Silicon Metal GPU (~1.75 GB download, ~950 MB on disk)',
  );
  assert.equal(
    qwen3AssetDescriptionKey('metal', false),
    'Apple Silicon Metal GPU high-quality recognition',
  );
  assert.equal(
    qwen3AssetDescriptionKey('cpu', true),
    'Cross-platform CPU (~1.75 GB download, ~950 MB on disk · slower, 8+ cores recommended)',
  );
  assert.equal(
    qwen3AssetDescriptionKey('cpu', false),
    'Cross-platform CPU high-quality recognition (slower, 8+ cores recommended)',
  );
});

test('Whisper Small INT8 tier helpers resolve model ID, bundle states, and ONNX runtime classification', () => {
  assert.equal(WHISPER_SMALL_LOCAL_VOICE_MODEL_ID, 'whisper-small-int8');
  assert.equal(WHISPER_BASE_BUNDLE_IDS.length, 3);
  assert.equal(WHISPER_SMALL_BUNDLE_IDS.length, 3);
  assert.equal(isOnnxWhisperModelId(null), true);
  assert.equal(isOnnxWhisperModelId('whisper-base-int8'), true);
  assert.equal(isOnnxWhisperModelId(WHISPER_SMALL_LOCAL_VOICE_MODEL_ID), true);
  assert.equal(isOnnxWhisperModelId(QWEN3_ASR_LOCAL_VOICE_MODEL_ID), false);
  assert.equal(
    selectedLocalVoiceModelId({
      kind: 'local_native',
      modelId: WHISPER_SMALL_LOCAL_VOICE_MODEL_ID,
    }),
    'whisper-small-int8',
  );

  const smallAssets = WHISPER_SMALL_BUNDLE_IDS.map((id, idx) => ({
    id,
    kind: 'asr_model',
    displayName: id,
    version: 'openai-whisper-small-int8-8f3c18b3',
    license: 'MIT',
    expectedBytes: 1000,
    installedBytes: idx < 2 ? 1000 : 0,
    downloadedBytes: idx < 2 ? 1000 : 0,
    state: idx < 2 ? 'installed' : 'not_installed',
    verified: idx < 2,
    error: null,
  }));
  const partial = summarizeVoiceAssetGroup(smallAssets);
  assert.equal(partial.state, 'partial');
  assert.equal(partial.installedBytes, 2000);

  const readyStatus = {
    revision: 4,
    policy: {
      target: { kind: 'local_native', modelId: WHISPER_SMALL_LOCAL_VOICE_MODEL_ID },
      allowLoopback: false,
      language: 'zh',
      prompt: null,
    },
    choices: [],
    resolved: null,
    localNative: {
      modelId: WHISPER_SMALL_LOCAL_VOICE_MODEL_ID,
      ready: true,
      assetsReady: true,
      ortReady: true,
      blockedReason: null,
      detail: null,
    },
  };
  assert.deepEqual(resolveRecordingTarget(readyStatus, false), {
    kind: 'local_native',
    modelId: 'whisper-small-int8',
  });
});

test('auto-enable and auto-select refuse connections missing a required dictation credential and keep existing target intact', async () => {
  const existingWorking = {
    name: 'Working OpenAI',
    providerName: 'openai',
    basis: { connectionId: 'conn-openai', revision: 1 },
    supportedProtocols: ['openai_audio_transcriptions'],
    defaultProtocol: 'openai_audio_transcriptions',
    defaultModel: 'whisper-1',
    audioDestination: 'remote_endpoint',
    endpointHost: 'api.openai.com',
    hasCredential: true,
    apiKeyRequired: true,
    ready: true,
    blockedReason: null,
  };
  const keylessDeepSeek = {
    name: 'DeepSeek',
    providerName: 'deepseek',
    basis: { connectionId: 'conn-ds-nokey', revision: 1 },
    supportedProtocols: ['deepseek_tools_asr'],
    defaultProtocol: 'deepseek_tools_asr',
    defaultModel: null,
    audioDestination: 'remote_endpoint',
    endpointHost: 'api.deepseek.com',
    hasCredential: false,
    apiKeyRequired: true,
    ready: false,
    blockedReason: 'missing_credential',
  };
  const keylessLoopback = {
    name: 'Local Whisper',
    providerName: 'openai-compatible',
    basis: { connectionId: 'conn-local', revision: 1 },
    supportedProtocols: ['openai_audio_transcriptions'],
    defaultProtocol: 'openai_audio_transcriptions',
    defaultModel: 'whisper-1',
    audioDestination: 'host_loopback',
    endpointHost: '127.0.0.1:8080',
    hasCredential: false,
    apiKeyRequired: false,
    ready: true,
    blockedReason: null,
  };

  assert.equal(canAutoSelectDictationChoice(existingWorking), true);
  assert.equal(canAutoSelectDictationChoice(keylessDeepSeek), false);
  assert.equal(canAutoSelectDictationChoice(keylessLoopback), true);
  assert.equal(canAutoSelectDictationChoice(null), false);

  let currentPolicy = {
    target: {
      kind: 'connection',
      connectionId: 'conn-openai',
      protocol: 'openai_audio_transcriptions',
      model: 'whisper-1',
    },
    allowLoopback: true,
    language: null,
    prompt: null,
  };
  let revision = 3;
  const committedTargets = [];

  const host = {
    dictationStoragePrefix: () => 'test-auto-select:',
    async query(endpoint, method) {
      assert.equal(endpoint, 'settings');
      assert.equal(method, 'dictationStatus');
      return {
        revision,
        policy: currentPolicy,
        choices: [existingWorking, keylessDeepSeek, keylessLoopback],
        resolved: {
          connectionId: currentPolicy.target.connectionId,
          name: 'Working OpenAI',
          providerName: 'openai',
          basis: { connectionId: currentPolicy.target.connectionId, revision: 1 },
          protocol: currentPolicy.target.protocol,
          model: currentPolicy.target.model,
          audioDestination: 'remote_endpoint',
          endpointHost: 'api.openai.com',
          ready: true,
          blockedReason: null,
        },
      };
    },
    async settingsMutation(_endpoint, _method, input) {
      committedTargets.push(input.mutation.value.target);
      currentPolicy = input.mutation.value;
      revision += 1;
      return { reply: { kind: 'committed', revision } };
    },
  };
  const storage = makeMemoryStorage();
  const prefs = createDictationPreferences({
    host,
    storage,
    signal: makeSignal,
    tr: (k) => k,
    extractMutationValue: (reply) => reply,
  });

  // Keyless DeepSeek requires a credential in dictation.rs: neither enableForConnection nor autoSelectConnection may overwrite conn-openai or flip enabled.
  assert.equal(await prefs.enableForConnection('conn-ds-nokey'), false);
  assert.equal(await prefs.autoSelectConnection('conn-ds-nokey'), false);
  assert.equal(prefs.enabled(), false);
  assert.equal(committedTargets.length, 0);
  assert.equal(currentPolicy.target.connectionId, 'conn-openai');

  // Keyless loopback (apiKeyRequired: false) is accepted by dictation.rs and auto-selected cleanly.
  assert.equal(await prefs.enableForConnection('conn-local'), true);
  assert.equal(prefs.enabled(), true);
  assert.equal(committedTargets.length, 1);
  assert.equal(committedTargets[0].connectionId, 'conn-local');
});

test('Qwen3-ASR 1.7B flagship tier helpers and 5-asset bundle summarization', async () => {
  const core = await import('../app/dictationSettingsCore.ts');
  assert.equal(core.QWEN3_ASR_1_7B_LOCAL_VOICE_MODEL_ID, 'qwen3-asr-1.7b-q8');
  assert.equal(core.QWEN3_ASR_1_7B_BUNDLE_IDS.length, 5);
  assert.equal(core.isQwen3AsrModelId('qwen3-asr-0.6b-q8'), true);
  assert.equal(core.isQwen3AsrModelId('qwen3-asr-1.7b-q8'), true);
  assert.equal(core.isQwen3AsrModelId('whisper-base-int8'), false);
  assert.equal(core.isOnnxWhisperModelId('qwen3-asr-1.7b-q8'), false);

  assert.equal(
    core.qwen3_1_7bModelOptionTitleKey('metal'),
    'Qwen3-ASR 1.7B (Apple Silicon GPU · Highest accuracy)',
  );
  assert.equal(
    core.qwen3_1_7bModelOptionTitleKey('cpu'),
    'Qwen3-ASR 1.7B (CPU · Highest accuracy, slower)',
  );
  assert.equal(
    core.qwen3_1_7bAssetDescriptionKey('metal', true),
    'Apple Silicon Metal GPU (~4.38 GB download, ~2.3 GB on disk)',
  );
  assert.equal(
    core.qwen3_1_7bAssetDescriptionKey('metal', false),
    'Apple Silicon Metal GPU highest-accuracy recognition',
  );
  assert.equal(
    core.qwen3_1_7bAssetDescriptionKey('cpu', true),
    'Cross-platform CPU (~4.38 GB download, ~2.3 GB on disk · slower, 16 GB RAM recommended)',
  );

  const mockAssets = [
    {
      id: 'qwen3-asr-1.7b-config',
      state: 'installed',
      verified: true,
      expectedBytes: 6194,
      installedBytes: 6194,
      downloadedBytes: 6194,
    },
    {
      id: 'qwen3-asr-1.7b-vocab',
      state: 'installed',
      verified: true,
      expectedBytes: 2776833,
      installedBytes: 2776833,
      downloadedBytes: 2776833,
    },
    {
      id: 'qwen3-asr-1.7b-merges',
      state: 'installed',
      verified: true,
      expectedBytes: 1671853,
      installedBytes: 1671853,
      downloadedBytes: 1671853,
    },
    {
      id: 'qwen3-asr-1.7b-weights-1',
      state: 'installed',
      verified: true,
      expectedBytes: 4220320824,
      installedBytes: 2463489152,
      downloadedBytes: 2463489152,
    },
    {
      id: 'qwen3-asr-1.7b-weights-2',
      state: 'installed',
      verified: true,
      expectedBytes: 478200688,
      installedBytes: 0,
      downloadedBytes: 0,
    },
  ];
  assert.equal(core.hasQwen3Asr17bAssets({ assets: mockAssets }), true);
  assert.equal(core.hasQwen3Asr17bAssets({ assets: [] }), false);
  const summary = core.summarizeVoiceAssetGroup(mockAssets);
  assert.equal(summary.state, 'installed');
  assert.equal(summary.verified, true);
  assert.equal(summary.installedBytes, 6194 + 2776833 + 1671853 + 2463489152);
});
