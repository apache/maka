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

export interface SupportedLocaleEntry {
  readonly tag: string;
  readonly autonym: string;
}

export interface DictationLanguageOption {
  readonly id: string;
  readonly label: string;
}

export type DictationLanguagePreference = 'auto' | string;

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

/**
 * Derives deduplicated BCP 47 dictation language choices from the app's
 * supported locale catalog.
 */
export function buildDictationLanguageOptions(
  locales: readonly SupportedLocaleEntry[],
): DictationLanguageOption[] {
  const seen = new Set<string>();
  const options: DictationLanguageOption[] = [];
  for (const entry of locales) {
    const normalized = normalizeSpeechLangTag(entry.tag);
    if (!normalized || seen.has(normalized)) continue;
    seen.add(normalized);
    options.push({ id: normalized, label: entry.autonym });
  }
  return options;
}

export function isDictationLanguagePreference(
  value: string,
  locales?: readonly SupportedLocaleEntry[],
): value is DictationLanguagePreference {
  if (value === 'auto') return true;
  if (locales) {
    return buildDictationLanguageOptions(locales).some((option) => option.id === value);
  }
  return normalizeSpeechLangTag(value) === value;
}

export interface DictationLangInput {
  /** User's explicit mobile dictation language preference. */
  preference: DictationLanguagePreference;
  /** Optional Host dictation language policy (e.g. from settings.watchAssistantPreferences). */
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
    return normalizeSpeechLangTag(input.preference);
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
  | 'Speech recognition service is busy. Try again in a moment.'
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
  if (error === 'busy') {
    return 'Speech recognition service is busy. Try again in a moment.';
  }
  if (error === 'audio-capture' || error === 'failed') {
    return 'Dictation stopped. Try again.';
  }
  if (os === 'android') {
    return 'Speech recognition service is unavailable on this device. Install or enable a system speech service.';
  }
  return 'On-device dictation is unavailable. You can still type.';
}

export interface HostDictationPolicySnapshot {
  language?: string | null;
  polishEnabled?: boolean;
}

interface HostPolicyRecord {
  generation: number;
  policy?: HostDictationPolicySnapshot;
  unsupportedPolish: boolean;
}

/**
 * Per-host dictation policy store keyed strictly by `rootId`.
 * Replacing or clearing a `rootId` overwrites older generations so stale entries
 * never accumulate across reconnects.
 */
export class HostDictationPolicyStore {
  private readonly records = new Map<string, HostPolicyRecord>();

  getPolicy(
    rootId: string,
    generation: number | undefined,
  ): HostDictationPolicySnapshot | undefined {
    if (generation === undefined) return undefined;
    const record = this.records.get(rootId);
    return record && record.generation === generation ? record.policy : undefined;
  }

  setPolicy(rootId: string, generation: number, policy: HostDictationPolicySnapshot): void {
    const existing = this.records.get(rootId);
    const unsupportedPolish =
      existing && existing.generation === generation ? existing.unsupportedPolish : false;
    this.records.set(rootId, { generation, policy, unsupportedPolish });
  }

  clearPolicy(rootId: string, generation?: number): void {
    const existing = this.records.get(rootId);
    if (!existing) return;
    if (generation !== undefined && existing.generation !== generation) return;
    if (existing.unsupportedPolish) {
      this.records.set(rootId, {
        generation: existing.generation,
        policy: undefined,
        unsupportedPolish: true,
      });
    } else {
      this.records.delete(rootId);
    }
  }

  markPolishUnsupported(rootId: string, generation: number): void {
    const existing = this.records.get(rootId);
    const policy = existing && existing.generation === generation ? existing.policy : undefined;
    this.records.set(rootId, { generation, policy, unsupportedPolish: true });
  }

  isPolishUnsupported(rootId: string, generation: number | undefined): boolean {
    if (generation === undefined) return false;
    const record = this.records.get(rootId);
    return Boolean(record && record.generation === generation && record.unsupportedPolish);
  }

  deleteHost(rootId: string, generation?: number): void {
    if (generation === undefined) {
      this.records.delete(rootId);
      return;
    }
    const existing = this.records.get(rootId);
    if (existing && existing.generation === generation) {
      this.records.delete(rootId);
    }
  }

  get size(): number {
    return this.records.size;
  }
}

export interface HostPolicyWatchHandle {
  stop(): void;
}

interface SharedWatchEntry {
  key: string;
  rootId: string;
  generation: number;
  refs: number;
  handle: HostPolicyWatchHandle;
}

/**
 * Reference-counted registry of live `watchAssistantPreferences` subscriptions
 * keyed by `(rootId, generation)`. Multiple mounted `ChatScreen` instances on
 * the same Host generation share one watch; only the final subscriber's release
 * stops the watch and clears that generation's policy (without disturbing a
 * newer generation that may have already replaced `rootId` in the store).
 */
export class SharedHostPolicyWatchManager {
  private readonly watches = new Map<string, SharedWatchEntry>();
  private readonly store: HostDictationPolicyStore;

  constructor(store: HostDictationPolicyStore) {
    this.store = store;
  }

  private static watchKey(rootId: string, generation: number): string {
    return JSON.stringify([rootId, generation]);
  }

  hasActiveWatch(rootId: string): boolean {
    for (const entry of this.watches.values()) {
      if (entry.rootId === rootId) return true;
    }
    return false;
  }

  refCount(rootId: string, generation: number): number {
    return this.watches.get(SharedHostPolicyWatchManager.watchKey(rootId, generation))?.refs ?? 0;
  }

  acquire(
    rootId: string,
    generation: number,
    openWatch: (
      onPolicy: (policy: HostDictationPolicySnapshot) => void,
      onError: () => void,
    ) => HostPolicyWatchHandle,
  ): () => void {
    const key = SharedHostPolicyWatchManager.watchKey(rootId, generation);
    let entry = this.watches.get(key);
    if (entry) {
      entry.refs += 1;
    } else {
      const created: SharedWatchEntry = {
        key,
        rootId,
        generation,
        refs: 1,
        handle: { stop() {} },
      };
      this.watches.set(key, created);
      try {
        created.handle = openWatch(
          (policy) => {
            if (this.watches.get(key) !== created) return;
            this.store.setPolicy(rootId, generation, policy);
          },
          () => {
            if (this.watches.get(key) !== created) return;
            this.store.clearPolicy(rootId, generation);
          },
        );
      } catch (cause) {
        if (this.watches.get(key) === created) {
          this.watches.delete(key);
        }
        throw cause;
      }
      entry = created;
    }

    const owned = entry;
    let released = false;
    return () => {
      if (released) return;
      released = true;
      owned.refs -= 1;
      if (owned.refs > 0) return;
      if (this.watches.get(key) === owned) {
        this.watches.delete(key);
      }
      owned.handle.stop();
      this.store.clearPolicy(rootId, generation);
    };
  }
}

export interface DictationTransitionState {
  phase: 'starting' | 'listening' | 'finishing' | 'polishing';
  cloud?: boolean;
  generation?: number;
}

export type DictationGuardAction = 'keep' | 'cancel' | 'flush-raw';

/**
 * Decides how an active dictation responds to app lifecycle transitions:
 * - `polishing` + `background`: fail-open immediately and insert recognized raw text.
 * - active mic capture + `background` (or `listening` + `inactive`): cancel capture.
 */
export function dictationLifecycleAction(
  current: DictationTransitionState | null,
  lifecycleState: string,
): DictationGuardAction {
  if (!current) return 'keep';
  if (lifecycleState === 'background') {
    return current.phase === 'polishing' ? 'flush-raw' : 'cancel';
  }
  if (lifecycleState === 'inactive') {
    return current.phase === 'listening' ? 'cancel' : 'keep';
  }
  return 'keep';
}

/**
 * Decides how an active dictation responds to Host connection generation changes:
 * - `polishing` when Host disconnects/changes: fail-open immediately with raw text.
 * - iOS cloud recording when its Host generation disconnects/changes: cancel.
 * - on-device local dictation (`cloud !== true`): keep running uninterrupted.
 */
export function dictationHostChangeAction(
  current: DictationTransitionState | null,
  nextGeneration: number | undefined,
): DictationGuardAction {
  if (!current) return 'keep';
  if (current.phase === 'polishing') {
    return current.generation !== nextGeneration ? 'flush-raw' : 'keep';
  }
  if (current.cloud && current.generation !== undefined && current.generation !== nextGeneration) {
    return 'cancel';
  }
  return 'keep';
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
 * Late rejections after timeout are absorbed so they never become unhandled.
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
  type CallResult =
    | { ok: true; value: Partial<DictationPolishReply> | null | undefined }
    | { ok: false; cause: unknown };
  const settledCall: Promise<CallResult> = Promise.resolve()
    .then(() => callPolish(rawText))
    .then(
      (value) => ({ ok: true as const, value }),
      (cause: unknown) => ({ ok: false as const, cause }),
    );
  try {
    const timedOut = Symbol('timeout');
    const race = await Promise.race([
      settledCall,
      new Promise<typeof timedOut>((resolve) => {
        timer = setTimeout(() => resolve(timedOut), timeoutMs);
      }),
    ]);
    if (race === timedOut) {
      return fallback;
    }
    if (!race.ok) {
      return {
        ...fallback,
        unsupported: Boolean(options?.isRejected?.(race.cause)),
      };
    }
    const result = race.value;
    if (!result || typeof result.text !== 'string') {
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
  } finally {
    if (timer !== undefined) clearTimeout(timer);
  }
}
