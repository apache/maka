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
import { SUPPORTED_LOCALES } from '../../../../packages/plugin-sdk/src/i18n.ts';
import {
  buildDictationLanguageOptions,
  buildSpeechStartOptions,
  dictationErrorKey,
  dictationHostChangeAction,
  dictationLifecycleAction,
  HostDictationPolicyStore,
  isDictationLanguagePreference,
  isUnsupportedPolishRejection,
  normalizeSpeechLangTag,
  resolveDictationLang,
  runDictationPolish,
  SharedHostPolicyWatchManager,
  shouldAttemptHostPolish,
  supportsCloudDictation,
} from '../app/state/dictationPolicy.ts';

test('cloud dictation is restricted to iOS and disabled on Android', () => {
  assert.equal(supportsCloudDictation('ios'), true);
  assert.equal(supportsCloudDictation('android'), false);
  assert.equal(supportsCloudDictation('macos'), false);
});

test('dictation language options are dynamically derived from SUPPORTED_LOCALES and normalized', () => {
  const options = buildDictationLanguageOptions(SUPPORTED_LOCALES);
  assert.equal(options.length, SUPPORTED_LOCALES.length);
  assert.deepEqual(options[0], { id: 'en-US', label: 'English' });
  assert.ok(options.some((opt) => opt.id === 'zh-CN' && opt.label === '简体中文'));
  assert.ok(options.some((opt) => opt.id === 'ja-JP' && opt.label === '日本語'));
  assert.ok(options.some((opt) => opt.id === 'ko-KR' && opt.label === '한국어'));
  assert.ok(options.some((opt) => opt.id === 'fr-FR' && opt.label === 'Français'));
  assert.ok(options.some((opt) => opt.id === 'pt-BR' && opt.label === 'Português (Brasil)'));

  assert.equal(isDictationLanguagePreference('auto', SUPPORTED_LOCALES), true);
  assert.equal(isDictationLanguagePreference('ja-JP', SUPPORTED_LOCALES), true);
  assert.equal(isDictationLanguagePreference('en-US', SUPPORTED_LOCALES), true);
  assert.equal(isDictationLanguagePreference('tlh-AQ', SUPPORTED_LOCALES), false);

  assert.equal(normalizeSpeechLangTag('zh'), 'zh-CN');
  assert.equal(normalizeSpeechLangTag('en'), 'en-US');
  assert.equal(normalizeSpeechLangTag('zh_TW'), 'zh-TW');
  assert.equal(normalizeSpeechLangTag('auto'), undefined);
  assert.equal(normalizeSpeechLangTag('  '), undefined);
  assert.equal(normalizeSpeechLangTag('zh-CN;drop table'), undefined);
  assert.equal(normalizeSpeechLangTag('a'.repeat(36)), undefined);
});

test('resolveDictationLang follows explicit preference > Host policy > app locale > system', () => {
  assert.equal(
    resolveDictationLang({ preference: 'zh-CN', hostLanguage: 'en-US', appLanguage: 'ja' }),
    'zh-CN',
  );
  assert.equal(
    resolveDictationLang({ preference: 'ja-JP', hostLanguage: 'zh-CN', appLanguage: 'zh-CN' }),
    'ja-JP',
  );
  assert.equal(
    resolveDictationLang({ preference: 'auto', hostLanguage: 'zh', appLanguage: 'en' }),
    'zh-CN',
  );
  assert.equal(
    resolveDictationLang({ preference: 'auto', hostLanguage: null, appLanguage: 'en' }),
    'en-US',
  );
  assert.equal(
    resolveDictationLang({ preference: 'auto', hostLanguage: 'auto', appLanguage: 'auto' }),
    undefined,
  );
  assert.deepEqual(buildSpeechStartOptions('zh-CN'), { lang: 'zh-CN' });
  assert.equal(buildSpeechStartOptions(undefined), undefined);
});

test('dictationErrorKey distinguishes permission, offline pack, unsupported language, network, busy, and GMS unavailability', () => {
  assert.equal(
    dictationErrorKey('not-allowed', 'ios'),
    'Allow microphone and speech recognition access in iOS Settings to dictate.',
  );
  assert.equal(
    dictationErrorKey('not-allowed', 'android'),
    'Allow microphone access in Android Settings to dictate.',
  );
  assert.equal(
    dictationErrorKey('model-unavailable', 'ios'),
    'Offline speech pack is not downloaded. Download this language in iOS Settings.',
  );
  assert.equal(
    dictationErrorKey('model-unavailable', 'android'),
    'Offline speech pack is not downloaded. Download this language in Android speech settings.',
  );
  assert.equal(
    dictationErrorKey('language-not-supported', 'ios'),
    'This language is not supported for on-device dictation. Try switching Dictation Language in Settings.',
  );
  assert.equal(
    dictationErrorKey('network', 'android'),
    'Network error during dictation. Check your connection or download the offline speech pack.',
  );
  assert.equal(
    dictationErrorKey('busy', 'android'),
    'Speech recognition service is busy. Try again in a moment.',
  );
  assert.equal(
    dictationErrorKey('busy', 'ios'),
    'Speech recognition service is busy. Try again in a moment.',
  );
  assert.equal(
    dictationErrorKey('unavailable', 'android'),
    'Speech recognition service is unavailable on this device. Install or enable a system speech service.',
  );
  assert.equal(
    dictationErrorKey('unavailable', 'ios'),
    'On-device dictation is unavailable. You can still type.',
  );
  assert.equal(dictationErrorKey('no-speech', 'ios'), 'No speech detected.');
  assert.equal(dictationErrorKey('audio-capture', 'android'), 'Dictation stopped. Try again.');
  assert.equal(dictationErrorKey('failed', 'ios'), 'Dictation stopped. Try again.');
});

test('HostDictationPolicyStore tracks live updates by rootId without leaking old generations', () => {
  const store = new HostDictationPolicyStore();
  store.setPolicy('host-a', 1, { language: 'zh-CN', polishEnabled: true });
  assert.deepEqual(store.getPolicy('host-a', 1), { language: 'zh-CN', polishEnabled: true });
  assert.equal(store.size, 1);

  // Live watchAssistantPreferences update disables polish immediately on same generation.
  store.setPolicy('host-a', 1, { language: 'en-US', polishEnabled: false });
  assert.deepEqual(store.getPolicy('host-a', 1), { language: 'en-US', polishEnabled: false });

  // Marking unsupported scopes to generation 1 and does not leak to generation 2.
  store.markPolishUnsupported('host-a', 1);
  assert.equal(store.isPolishUnsupported('host-a', 1), true);

  // Reconnect with generation 2 overwrites generation 1 in place (size stays 1).
  store.setPolicy('host-a', 2, { language: 'ja-JP', polishEnabled: true });
  assert.equal(store.size, 1);
  assert.equal(store.getPolicy('host-a', 1), undefined);
  assert.equal(store.isPolishUnsupported('host-a', 1), false);
  assert.equal(store.isPolishUnsupported('host-a', 2), false);
  assert.deepEqual(store.getPolicy('host-a', 2), { language: 'ja-JP', polishEnabled: true });

  // Stream drop clears stale policy so polish stops opting in.
  store.clearPolicy('host-a', 2);
  assert.equal(store.getPolicy('host-a', 2), undefined);
  assert.equal(store.size, 0);
});

test('SharedHostPolicyWatchManager ref-counts subscribers per (rootId, generation) and protects newer generations', () => {
  const store = new HostDictationPolicyStore();
  const manager = new SharedHostPolicyWatchManager(store);

  const opened: Array<{
    generation: number;
    stopped: number;
    emit: (policy: { language?: string | null; polishEnabled?: boolean }) => void;
    fail: () => void;
  }> = [];

  const openFor =
    (generation: number) =>
    (
      onPolicy: (policy: { language?: string | null; polishEnabled?: boolean }) => void,
      onError: () => void,
    ) => {
      const rec = { generation, stopped: 0, emit: onPolicy, fail: onError };
      opened.push(rec);
      return {
        stop() {
          rec.stopped += 1;
        },
      };
    };

  // Parent and child ChatScreens mount on the same (host-a, gen=1) and share 1 watch.
  const releaseParent = manager.acquire('host-a', 1, openFor(1));
  const releaseChild = manager.acquire('host-a', 1, openFor(1));
  assert.equal(opened.length, 1);
  assert.equal(manager.refCount('host-a', 1), 2);

  opened[0].emit({ language: 'zh-CN', polishEnabled: true });
  assert.deepEqual(store.getPolicy('host-a', 1), { language: 'zh-CN', polishEnabled: true });

  // Unmounting the child decrements refs to 1; watch stays open and policy stays cached.
  releaseChild();
  // Calling releaseChild twice is idempotent and does not underflow.
  releaseChild();
  assert.equal(manager.refCount('host-a', 1), 1);
  assert.equal(opened[0].stopped, 0);
  assert.deepEqual(store.getPolicy('host-a', 1), { language: 'zh-CN', polishEnabled: true });

  // Live updates continue to reach the remaining parent subscriber.
  opened[0].emit({ language: 'en-US', polishEnabled: false });
  assert.deepEqual(store.getPolicy('host-a', 1), { language: 'en-US', polishEnabled: false });

  // Unmounting the final parent subscriber stops the watch and clears gen=1's cache.
  releaseParent();
  assert.equal(manager.refCount('host-a', 1), 0);
  assert.equal(opened[0].stopped, 1);
  assert.equal(store.getPolicy('host-a', 1), undefined);

  // Generation rollover: gen=2 mounts and populates host-a before gen=1 finishes tearing down.
  const releaseGen1 = manager.acquire('host-a', 1, openFor(1));
  opened[1].emit({ language: 'zh-CN', polishEnabled: true });
  const releaseGen2 = manager.acquire('host-a', 2, openFor(2));
  opened[2].emit({ language: 'ja-JP', polishEnabled: true });
  assert.deepEqual(store.getPolicy('host-a', 2), { language: 'ja-JP', polishEnabled: true });

  // Releasing old gen=1 stops gen=1's watch but MUST NOT clear gen=2's policy on host-a.
  releaseGen1();
  assert.equal(opened[1].stopped, 1);
  assert.equal(opened[2].stopped, 0);
  assert.deepEqual(store.getPolicy('host-a', 2), { language: 'ja-JP', polishEnabled: true });
  assert.equal(manager.hasActiveWatch('host-a'), true);

  releaseGen2();
  assert.equal(opened[2].stopped, 1);
  assert.equal(store.getPolicy('host-a', 2), undefined);
  assert.equal(manager.hasActiveWatch('host-a'), false);
});

test('polishing fails open on Host disconnect or background while local capture ignores Host pool churn', () => {
  const polishing = { phase: 'polishing' as const, cloud: false, generation: 7 };
  assert.equal(dictationHostChangeAction(polishing, 7), 'keep');
  assert.equal(dictationHostChangeAction(polishing, undefined), 'flush-raw');
  assert.equal(dictationHostChangeAction(polishing, 8), 'flush-raw');
  assert.equal(dictationLifecycleAction(polishing, 'background'), 'flush-raw');
  assert.equal(dictationLifecycleAction(polishing, 'inactive'), 'keep');
  assert.equal(dictationLifecycleAction(polishing, 'active'), 'keep');

  // Local on-device dictation survives Host connect/disconnect/reconnect.
  const localListening = { phase: 'listening' as const, cloud: false };
  assert.equal(dictationHostChangeAction(localListening, undefined), 'keep');
  assert.equal(dictationHostChangeAction(localListening, 9), 'keep');
  assert.equal(dictationLifecycleAction(localListening, 'background'), 'cancel');
  assert.equal(dictationLifecycleAction(localListening, 'inactive'), 'cancel');

  // Cloud dictation bound to Host generation 7 cancels when Host disconnects.
  const cloudListening = { phase: 'listening' as const, cloud: true, generation: 7 };
  assert.equal(dictationHostChangeAction(cloudListening, 7), 'keep');
  assert.equal(dictationHostChangeAction(cloudListening, undefined), 'cancel');
  assert.equal(dictationHostChangeAction(cloudListening, 8), 'cancel');
});

test('runDictationPolish returns polished text when paired Host supports polishDictation', async () => {
  let called = 0;
  const outcome = await runDictationPolish(
    'uh hello world',
    { connected: true, hasAgentEndpoint: true, hostPolishEnabled: true },
    async (rawText) => {
      called += 1;
      return { text: 'Hello, world.', rawText, polished: true };
    },
  );
  assert.equal(called, 1);
  assert.deepEqual(outcome, {
    text: 'Hello, world.',
    rawText: 'uh hello world',
    polished: true,
  });
});

test('runDictationPolish strictly opts in and skips RPC when policy is unknown, offline, unpaired, disabled, or unsupported', async () => {
  let called = 0;
  const call = async () => {
    called += 1;
    return { text: 'should not run', rawText: 'raw', polished: true };
  };

  assert.equal(
    shouldAttemptHostPolish('hello', {
      connected: true,
      hasAgentEndpoint: true,
      hostPolishEnabled: undefined,
    }),
    false,
  );
  assert.equal(
    shouldAttemptHostPolish('hello', {
      connected: false,
      hasAgentEndpoint: true,
      hostPolishEnabled: true,
    }),
    false,
  );
  assert.equal(
    shouldAttemptHostPolish('hello', {
      connected: true,
      hasAgentEndpoint: false,
      hostPolishEnabled: true,
    }),
    false,
  );
  assert.equal(
    shouldAttemptHostPolish('hello', {
      connected: true,
      hasAgentEndpoint: true,
      hostPolishEnabled: false,
    }),
    false,
  );
  assert.equal(
    shouldAttemptHostPolish('hello', {
      connected: true,
      hasAgentEndpoint: true,
      hostPolishEnabled: true,
      unsupported: true,
    }),
    false,
  );

  const unprimed = await runDictationPolish(
    'raw unprimed text',
    { connected: true, hasAgentEndpoint: true, hostPolishEnabled: undefined },
    call,
  );
  assert.deepEqual(unprimed, {
    text: 'raw unprimed text',
    rawText: 'raw unprimed text',
    polished: false,
  });

  const offline = await runDictationPolish(
    'raw offline text',
    { connected: false, hasAgentEndpoint: false, hostPolishEnabled: true },
    call,
  );
  assert.deepEqual(offline, {
    text: 'raw offline text',
    rawText: 'raw offline text',
    polished: false,
  });
  assert.equal(called, 0);
});

test('isUnsupportedPolishRejection matches only explicit unknown/unsupported method errors', () => {
  assert.equal(isUnsupportedPolishRejection(new Error('unknown method polishDictation')), true);
  assert.equal(
    isUnsupportedPolishRejection(new Error('unknown agent method: polishDictation')),
    true,
  );
  assert.equal(isUnsupportedPolishRejection(new Error('Method not found')), true);
  assert.equal(isUnsupportedPolishRejection(new Error('unsupported_method')), true);
  assert.equal(isUnsupportedPolishRejection(new Error('not implemented')), true);

  assert.equal(isUnsupportedPolishRejection(new Error('policy denied')), false);
  assert.equal(isUnsupportedPolishRejection(new Error('rate limit exceeded')), false);
  assert.equal(isUnsupportedPolishRejection(new Error('Computer is offline')), false);
  assert.equal(isUnsupportedPolishRejection(new Error('upstream model timeout')), false);
  assert.equal(isUnsupportedPolishRejection(null), false);
});

test('runDictationPolish fails open on timeout without unhandled rejection on late RPC failure', async () => {
  const enabledContext = {
    connected: true,
    hasAgentEndpoint: true,
    hostPolishEnabled: true,
  };
  const unhandled: unknown[] = [];
  const onUnhandled = (reason: unknown) => {
    unhandled.push(reason);
  };
  process.on('unhandledRejection', onUnhandled);
  try {
    let rejectLate: ((err: Error) => void) | undefined;
    const timedOut = await runDictationPolish(
      'keep this text',
      enabledContext,
      () =>
        new Promise((_, reject) => {
          rejectLate = reject;
        }),
      { timeoutMs: 10 },
    );
    assert.deepEqual(timedOut, {
      text: 'keep this text',
      rawText: 'keep this text',
      polished: false,
    });
    // Simulate in-flight RPC rejecting well after the 4500ms client timeout.
    rejectLate?.(new Error('late upstream disconnect'));
    await new Promise((resolve) => setTimeout(resolve, 25));
    assert.deepEqual(unhandled, []);
  } finally {
    process.off('unhandledRejection', onUnhandled);
  }

  const blankReply = await runDictationPolish('keep this text', enabledContext, async () => ({
    text: '   ',
    rawText: 'keep this text',
    polished: true,
  }));
  assert.deepEqual(blankReply, {
    text: 'keep this text',
    rawText: 'keep this text',
    polished: false,
  });

  const unknownMethodErr = new Error('unknown method polishDictation');
  const rejectedUnsupported = await runDictationPolish(
    'keep this text',
    enabledContext,
    async () => {
      throw unknownMethodErr;
    },
    { isRejected: isUnsupportedPolishRejection },
  );
  assert.deepEqual(rejectedUnsupported, {
    text: 'keep this text',
    rawText: 'keep this text',
    polished: false,
    unsupported: true,
  });

  const transientPolicyErr = new Error('policy temporarily unavailable');
  const rejectedTransient = await runDictationPolish(
    'keep this text',
    enabledContext,
    async () => {
      throw transientPolicyErr;
    },
    { isRejected: isUnsupportedPolishRejection },
  );
  assert.deepEqual(rejectedTransient, {
    text: 'keep this text',
    rawText: 'keep this text',
    polished: false,
    unsupported: false,
  });
});
