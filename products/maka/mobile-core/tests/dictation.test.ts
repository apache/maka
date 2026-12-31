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
  buildSpeechStartOptions,
  dictationErrorKey,
  isDictationLanguagePreference,
  isUnsupportedPolishRejection,
  normalizeSpeechLangTag,
  resolveDictationLang,
  runDictationPolish,
  shouldAttemptHostPolish,
  supportsCloudDictation,
} from '../app/state/dictationPolicy.ts';

test('cloud dictation is restricted to iOS and disabled on Android', () => {
  assert.equal(supportsCloudDictation('ios'), true);
  assert.equal(supportsCloudDictation('android'), false);
  assert.equal(supportsCloudDictation('macos'), false);
});

test('dictation language preference validation and lang tag normalization', () => {
  assert.equal(isDictationLanguagePreference('auto'), true);
  assert.equal(isDictationLanguagePreference('zh-CN'), true);
  assert.equal(isDictationLanguagePreference('en-US'), true);
  assert.equal(isDictationLanguagePreference('fr-FR'), false);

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
    resolveDictationLang({ preference: 'en-US', hostLanguage: 'zh-CN', appLanguage: 'zh-CN' }),
    'en-US',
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

test('dictationErrorKey distinguishes permission, offline pack, unsupported language, network, and GMS unavailability', () => {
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

test('runDictationPolish fails open on timeout, blank response, or rejection without blocking', async () => {
  const enabledContext = {
    connected: true,
    hasAgentEndpoint: true,
    hostPolishEnabled: true,
  };
  const timedOut = await runDictationPolish(
    'keep this text',
    enabledContext,
    () => new Promise(() => {}),
    { timeoutMs: 15 },
  );
  assert.deepEqual(timedOut, {
    text: 'keep this text',
    rawText: 'keep this text',
    polished: false,
  });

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
