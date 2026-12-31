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

export type DictationLanguagePreference = 'auto' | 'zh-CN' | 'en-US';

export const DICTATION_LANGUAGE_OPTIONS = ['auto', 'zh-CN', 'en-US'] as const;

export function isDictationLanguagePreference(value: string): value is DictationLanguagePreference {
  return value === 'auto' || value === 'zh-CN' || value === 'en-US';
}

/**
 * Host cloud dictation (DeepSeek recording transfer via `maka/ios`) is only
 * implemented on iOS. Android runs on-device speech recognition directly.
 */
export function supportsCloudDictation(os: string): boolean {
  return os === 'ios';
}

const BARE_LANG_DEFAULTS: Readonly<Record<string, string>> = {
  zh: 'zh-CN',
  en: 'en-US',
  ja: 'ja-JP',
  ko: 'ko-KR',
  de: 'de-DE',
  es: 'es-ES',
  fr: 'fr-FR',
  it: 'it-IT',
  ru: 'ru-RU',
  pt: 'pt-BR',
};

const BCP47_TAG_RE = /^[A-Za-z0-9]+(?:-[A-Za-z0-9]+)*$/;

/**
 * Normalizes a language tag for `nsh-extra` `Speech.start({ lang })`.
 * Returns `undefined` for `auto`, blank values, or malformed tags so the
 * native layer never rejects the request with a range error.
 */
export function normalizeSpeechLangTag(raw: string | null | undefined): string | undefined {
  if (!raw) return undefined;
  const trimmed = raw.trim().replaceAll('_', '-');
  if (!trimmed || trimmed.toLowerCase() === 'auto') return undefined;
  const mapped = BARE_LANG_DEFAULTS[trimmed.toLowerCase()] ?? trimmed;
  if (mapped.length > 35 || !BCP47_TAG_RE.test(mapped)) return undefined;
  return mapped;
}

export interface DictationLangInput {
  /** User's explicit mobile dictation language preference. */
  preference: DictationLanguagePreference;
  /** Optional Host dictation language policy (e.g. from settings.assistantPreferences). */
  hostLanguage?: string | null;
  /** Optional explicit app UI language preference ('auto' defers to system). */
  appLanguage?: string | null;
}

/**
 * Resolves the BCP 47 `lang` passed to `Speech.start({ lang })`.
 * Priority: explicit mobile dictation preference > Host dictation language >
 * explicit app UI language > system default (`undefined`).
 */
export function resolveDictationLang(input: DictationLangInput): string | undefined {
  if (input.preference !== 'auto') {
    return input.preference;
  }
  return normalizeSpeechLangTag(input.hostLanguage) ?? normalizeSpeechLangTag(input.appLanguage);
}

export function buildSpeechStartOptions(lang: string | undefined): { lang: string } | undefined {
  return lang ? { lang } : undefined;
}

export type DictationErrorMessageKey =
  | 'Allow microphone and speech recognition access in iOS Settings to dictate.'
  | 'Allow microphone access in Android Settings to dictate.'
  | 'No speech detected.'
  | 'Offline speech pack is not downloaded. Download this language in iOS Settings.'
  | 'Offline speech pack is not downloaded. Download this language in Android speech settings.'
  | 'This language is not supported for on-device dictation. Try switching Dictation Language in Settings.'
  | 'Network error during dictation. Check your connection or download the offline speech pack.'
  | 'Speech recognition service is unavailable on this device. Install or enable a system speech service.'
  | 'On-device dictation is unavailable. You can still type.'
  | 'Dictation stopped. Try again.';

/**
 * Maps an `nsh-extra` speech error code and mobile platform to an actionable
 * localized message key.
 */
export function dictationErrorKey(error: string | undefined, os: string): DictationErrorMessageKey {
  if (error === 'not-allowed') {
    return os === 'ios'
      ? 'Allow microphone and speech recognition access in iOS Settings to dictate.'
      : 'Allow microphone access in Android Settings to dictate.';
  }
  if (error === 'no-speech' || !error) {
    return 'No speech detected.';
  }
  if (error === 'model-unavailable') {
    return os === 'ios'
      ? 'Offline speech pack is not downloaded. Download this language in iOS Settings.'
      : 'Offline speech pack is not downloaded. Download this language in Android speech settings.';
  }
  if (error === 'language-not-supported') {
    return 'This language is not supported for on-device dictation. Try switching Dictation Language in Settings.';
  }
  if (error === 'network') {
    return 'Network error during dictation. Check your connection or download the offline speech pack.';
  }
  if (error === 'audio-capture' || error === 'failed') {
    return 'Dictation stopped. Try again.';
  }
  if (os === 'android') {
    return 'Speech recognition service is unavailable on this device. Install or enable a system speech service.';
  }
  return 'On-device dictation is unavailable. You can still type.';
}

export interface HostPolishContext {
  connected: boolean;
  hasAgentEndpoint: boolean;
  /** Must be `true` (explicitly enabled on Host); `undefined` or `false` skips polish immediately. */
  hostPolishEnabled?: boolean;
  /** `true` when this Host connection already reported `agent.polishDictation` unsupported. */
  unsupported?: boolean;
}

export function shouldAttemptHostPolish(rawText: string, context: HostPolishContext): boolean {
  if (!rawText.trim()) return false;
  if (!context.connected || !context.hasAgentEndpoint) return false;
  if (context.hostPolishEnabled !== true) return false;
  if (context.unsupported) return false;
  return true;
}

const UNSUPPORTED_METHOD_RE =
  /\b(?:unknown(?:[\s_-]+\w+)?[\s_-]+method|unsupported[\s_-]+method|method[\s_-]+not[\s_-]+found|not[\s_-]+implemented|unimplemented)\b/i;

/**
 * Returns true only when an error explicitly indicates the Host does not
 * implement `agent.polishDictation`, avoiding permanent disablement on
 * transient or policy rejections.
 */
export function isUnsupportedPolishRejection(cause: unknown): boolean {
  const message = cause instanceof Error ? cause.message : typeof cause === 'string' ? cause : '';
  return UNSUPPORTED_METHOD_RE.test(message);
}

export const MOBILE_DICTATION_POLISH_TIMEOUT_MS = 4500;

export interface DictationPolishReply {
  text: string;
  rawText: string;
  polished: boolean;
}

export interface DictationPolishOutcome {
  text: string;
  rawText: string;
  polished: boolean;
  unsupported?: boolean;
}

/**
 * Optionally polishes a dictation transcript via a paired Host's
 * `agent.polishDictation` mutation. Strictly fail-open and bounded by timeout
 * so offline, unpaired, slow, or older Hosts never block text insertion.
 */
export async function runDictationPolish(
  rawText: string,
  context: HostPolishContext,
  callPolish: (rawText: string) => Promise<Partial<DictationPolishReply> | null | undefined>,
  options?: {
    timeoutMs?: number;
    isRejected?: (cause: unknown) => boolean;
  },
): Promise<DictationPolishOutcome> {
  const fallback: DictationPolishOutcome = { text: rawText, rawText, polished: false };
  if (!shouldAttemptHostPolish(rawText, context)) {
    return fallback;
  }
  const timeoutMs = options?.timeoutMs ?? MOBILE_DICTATION_POLISH_TIMEOUT_MS;
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    const timedOut = Symbol('timeout');
    const result = await Promise.race([
      callPolish(rawText),
      new Promise<typeof timedOut>((resolve) => {
        timer = setTimeout(() => resolve(timedOut), timeoutMs);
      }),
    ]);
    if (result === timedOut || !result || typeof result.text !== 'string') {
      return fallback;
    }
    const nextText = result.text.trim();
    if (!nextText) {
      return fallback;
    }
    return {
      text: nextText,
      rawText: typeof result.rawText === 'string' ? result.rawText : rawText,
      polished: Boolean(result.polished),
    };
  } catch (cause) {
    return {
      ...fallback,
      unsupported: Boolean(options?.isRejected?.(cause)),
    };
  } finally {
    if (timer !== undefined) clearTimeout(timer);
  }
}
