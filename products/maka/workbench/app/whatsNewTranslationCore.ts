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

import { normalizeLocaleTag } from '../../../../packages/plugin-sdk/src/i18n.ts';
import type { OperationReply } from '../../../../packages/plugin-sdk/src/index.js';

export type WhatsNewTargetLocale = 'zh-Hans' | 'zh-Hant';

export const WHATS_NEW_TRANSLATION_STORAGE_KEY = 'maka.whatsNew.translations.v1';
export const WHATS_NEW_TRANSLATION_MAX_CACHE_ENTRIES = 5;
export const WHATS_NEW_TRANSLATION_TIMEOUT_MS = 30_000;
export const WHATS_NEW_TRANSLATION_MAX_TOKENS = 4096;
export const WHATS_NEW_TRANSLATION_MAX_INPUT_CHARS = 16_000;
export const WHATS_NEW_TRANSLATION_MAX_OUTPUT_CHARS = 24_000;
export const WHATS_NEW_TRANSLATION_MAX_STORAGE_BYTES = 128 * 1024;

const CODE_FENCE_BLOCK_RE =
  /(?:^[ \t]*```[^\n]*\n[\s\S]*?^[ \t]*```\s*$|^[ \t]*~~~[^\n]*\n[\s\S]*?^[ \t]*~~~\s*$)/gm;
const INLINE_CODE_RE = /`[^`]+`/g;
const MARKDOWN_LINK_URL_RE = /\]\([^)]+\)/g;
const BARE_URL_RE = /https?:\/\/\S+/gi;
const HANDLE_RE = /(?:^|\s)@[A-Za-z0-9_-]+/g;
const CONVENTIONAL_COMMIT_PREFIX_RE =
  /(^|\n)[ \t]*(?:(?:[-*+]|\d+\.)[ \t]+)?(?:feat|fix|chore|docs|style|refactor|perf|test|build|ci|revert)(?:\([^)\n]+\))?!?:\s*/gi;
const HAN_CHAR_RE = /[\u3400-\u4DBF\u4E00-\u9FFF\uF900-\uFAFF]/g;
const LATIN_CHAR_RE = /[A-Za-z]/g;
const OUTER_FENCE_RE = /^```(?:markdown|md)?\s*\n([\s\S]*?)\n```\s*$/i;

export interface WhatsNewSignal<T> {
  (): T;
  set(next: T): void;
}

export interface WhatsNewTranslationStorage {
  getItem(key: string): Promise<string | null>;
  setItem(key: string, value: string): Promise<void>;
}

export type WhatsNewSampleEvent =
  | { kind: 'progress'; value: unknown }
  | { kind: 'not_dispatched' }
  | { kind: 'finished'; reply: OperationReply; cleanupError: string | null };

export interface WhatsNewSampleMutation {
  next(): Promise<WhatsNewSampleEvent | null>;
  cancel(): void;
}

export interface WhatsNewSampleInput {
  readonly system: string;
  readonly messages: ReadonlyArray<{ readonly role: 'user'; readonly content: string }>;
  readonly thinkingLevel: 'least';
  readonly maxTokens: number;
}

export interface WhatsNewTranslationCacheEntry {
  readonly key: string;
  readonly version: string;
  readonly locale: WhatsNewTargetLocale;
  readonly contentHash: string;
  readonly translated: string;
  readonly updatedAt: number;
}

export interface WhatsNewTranslationView {
  readonly displayNotes: string;
  readonly translatedNotes: string | null;
  readonly isTranslated: boolean;
  readonly showingOriginal: boolean;
  readonly translating: boolean;
  readonly targetLocale: WhatsNewTargetLocale | null;
}

export interface WhatsNewSyncParams {
  readonly visible: boolean;
  readonly version: string;
  readonly notes: string | null | undefined;
  readonly uiLocale: string | null | undefined;
}

export interface WhatsNewViewParams {
  readonly version: string;
  readonly notes: string | null | undefined;
  readonly uiLocale: string | null | undefined;
}

/**
 * Only Chinese UI locales trigger on-demand What's New translation:
 * - zh-CN / zh-Hans / zh-SG / zh -> Simplified Chinese ('zh-Hans')
 * - zh-TW / zh-HK / zh-MO / zh-Hant -> Traditional Chinese ('zh-Hant')
 * All other UI locales (en, ja, ko, de, etc.) return null so English release
 * notes are displayed directly with zero model calls.
 */
export function resolveWhatsNewTargetLocale(
  uiLocale: string | null | undefined,
): WhatsNewTargetLocale | null {
  if (typeof uiLocale !== 'string' || !uiLocale.trim()) return null;
  const normalized = normalizeLocaleTag(uiLocale);
  if (!normalized) return null;
  const parts = normalized.toLowerCase().split('-');
  if (parts[0] !== 'zh') return null;

  const subtags: string[] = [];
  for (let i = 1; i < parts.length; i += 1) {
    const part = parts[i]!;
    if (part.length === 1) break;
    subtags.push(part);
  }
  if (subtags.includes('hans')) return 'zh-Hans';
  if (
    subtags.includes('hant') ||
    subtags.includes('tw') ||
    subtags.includes('hk') ||
    subtags.includes('mo')
  ) {
    return 'zh-Hant';
  }
  return 'zh-Hans';
}

function stripNonProseForLanguageCheck(notes: string): string {
  return notes
    .replace(/\r\n?/g, '\n')
    .replace(CODE_FENCE_BLOCK_RE, ' ')
    .replace(INLINE_CODE_RE, ' ')
    .replace(MARKDOWN_LINK_URL_RE, ']')
    .replace(BARE_URL_RE, ' ')
    .replace(HANDLE_RE, ' ')
    .replace(CONVENTIONAL_COMMIT_PREFIX_RE, '$1');
}

function countProseScripts(notes: string): { hanCount: number; latinCount: number } {
  const prose = stripNonProseForLanguageCheck(notes);
  const hanMatches = prose.match(HAN_CHAR_RE);
  const latinMatches = prose.match(LATIN_CHAR_RE);
  return {
    hanCount: hanMatches ? hanMatches.length : 0,
    latinCount: latinMatches ? latinMatches.length : 0,
  };
}

function hasChineseDominantScripts(hanCount: number, latinCount: number): boolean {
  if (hanCount === 0) return false;
  if (latinCount === 0) return true;
  if (hanCount >= 6) return hanCount * 4 >= latinCount;
  return hanCount * 5 >= latinCount * 2;
}

/**
 * Returns true when the release notes prose is already primarily Chinese.
 * Technical acronyms/identifiers (PDF, API, TypeScript, WebSocket, OAuth2, macOS)
 * and Conventional Commit prefixes are accounted for so Chinese technical
 * release notes are not misclassified as English.
 */
export function isChineseDominantNotes(notes: string | null | undefined): boolean {
  if (typeof notes !== 'string' || !notes.trim()) return false;
  const { hanCount, latinCount } = countProseScripts(notes);
  return hasChineseDominantScripts(hanCount, latinCount);
}

/**
 * Returns the target Chinese script when notes should be translated for the
 * given UI locale, or null when translation should be skipped.
 */
export function shouldTranslateWhatsNewNotes(
  notes: string | null | undefined,
  uiLocale: string | null | undefined,
): WhatsNewTargetLocale | null {
  const targetLocale = resolveWhatsNewTargetLocale(uiLocale);
  if (!targetLocale) return null;
  if (typeof notes !== 'string') return null;
  const trimmed = notes.trim();
  if (!trimmed || trimmed.length > WHATS_NEW_TRANSLATION_MAX_INPUT_CHARS) return null;
  const { hanCount, latinCount } = countProseScripts(trimmed);
  if (latinCount === 0) return null;
  if (hasChineseDominantScripts(hanCount, latinCount)) return null;
  return targetLocale;
}

/** Deterministic dual-seed FNV-1a digest for release notes content (zero runtime deps). */
export function hashWhatsNewNotes(notes: string): string {
  const normalized = notes.replace(/\r\n?/g, '\n').trim();
  let h1 = 0x811c9dc5;
  let h2 = 0x9e3779b1;
  for (let i = 0; i < normalized.length; i += 1) {
    const code = normalized.charCodeAt(i);
    h1 ^= code;
    h1 = Math.imul(h1, 0x01000193) >>> 0;
    h2 ^= (code + i) & 0xffff;
    h2 = Math.imul(h2, 0x85ebca6b) >>> 0;
  }
  return `${h1.toString(16).padStart(8, '0')}${h2.toString(16).padStart(8, '0')}-${normalized.length}`;
}

export function buildWhatsNewCacheKey(
  version: string,
  targetLocale: WhatsNewTargetLocale,
  notes: string,
): { readonly key: string; readonly contentHash: string } {
  const cleanVersion = version.trim();
  const contentHash = hashWhatsNewNotes(notes);
  return {
    key: `${cleanVersion}::${targetLocale}::${contentHash}`,
    contentHash,
  };
}

export function buildWhatsNewTranslationSystemPrompt(targetLocale: WhatsNewTargetLocale): string {
  const targetLanguage =
    targetLocale === 'zh-Hant' ? 'Traditional Chinese (繁體中文)' : 'Simplified Chinese (简体中文)';
  return [
    `Translate the following software release notes into concise, natural ${targetLanguage}.`,
    'Rules:',
    '- Preserve the original Markdown structure (headings, bullet lists, inline code, links, and line breaks).',
    '- Keep version numbers, PR/issue numbers (such as #8093), commit hashes, @handles, URLs, file paths, code identifiers, and technical proper nouns unchanged.',
    '- Translate only the provided content; do not invent changes, omit items, or add greetings or explanations.',
    '- Output only the translated Markdown.',
  ].join('\n');
}

/** Pure JS UTF-8 byte counter (QuickJS/NSH and Node compatible). */
export function utf8ByteLength(text: string): number {
  let bytes = 0;
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i);
    if (code < 0x80) {
      bytes += 1;
    } else if (code < 0x800) {
      bytes += 2;
    } else if (code >= 0xd800 && code <= 0xdbff && i + 1 < text.length) {
      const next = text.charCodeAt(i + 1);
      if (next >= 0xdc00 && next <= 0xdfff) {
        bytes += 4;
        i += 1;
      } else {
        bytes += 3;
      }
    } else {
      bytes += 3;
    }
  }
  return bytes;
}

export function sanitizeTranslatedReleaseNotes(
  raw: string,
  original: string,
  maxOutputChars = WHATS_NEW_TRANSLATION_MAX_OUTPUT_CHARS,
): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  let candidate = trimmed;
  const origTrimmed = original.trim();
  if (!origTrimmed.startsWith('```')) {
    const unwrapped = OUTER_FENCE_RE.exec(trimmed);
    if (unwrapped) {
      candidate = unwrapped[1]!.trim();
    }
  }
  if (!candidate || candidate.length > maxOutputChars) return null;
  return candidate;
}

export function extractSampleOutputText(reply: OperationReply): string | null {
  const receipt = reply.receipt;
  const outcome = receipt.kind === 'recorded' ? receipt.outcome : receipt;
  const result = outcome.kind === 'returned' ? outcome.result : outcome;
  if (result.kind !== 'success') return null;
  const value = result.value;
  if (
    value &&
    typeof value === 'object' &&
    'text' in value &&
    typeof (value as { text?: unknown }).text === 'string'
  ) {
    if ((value as { finishReason?: unknown }).finishReason === 'length') {
      return null;
    }
    return (value as { text: string }).text;
  }
  return null;
}

function isValidTargetLocale(value: unknown): value is WhatsNewTargetLocale {
  return value === 'zh-Hans' || value === 'zh-Hant';
}

function serializeCacheEntries(entries: readonly WhatsNewTranslationCacheEntry[]): string {
  return JSON.stringify({
    v: 1,
    entries,
  });
}

function trimEntriesToStorageBudget(
  list: WhatsNewTranslationCacheEntry[],
  maxEntries: number,
  maxStorageBytes: number,
): WhatsNewTranslationCacheEntry[] {
  const trimmed = list.slice(-maxEntries);
  while (trimmed.length > 0 && utf8ByteLength(serializeCacheEntries(trimmed)) > maxStorageBytes) {
    trimmed.shift();
  }
  return trimmed;
}

function parsePersistedEntries(
  raw: string | null,
  maxEntries: number,
  maxOutputChars: number,
  maxStorageBytes: number,
): WhatsNewTranslationCacheEntry[] {
  if (!raw) return [];
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return [];
  }
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return [];
  const list = (parsed as { entries?: unknown }).entries;
  if (!Array.isArray(list)) return [];
  const valid: WhatsNewTranslationCacheEntry[] = [];
  for (const item of list) {
    if (!item || typeof item !== 'object' || Array.isArray(item)) continue;
    const candidate = item as Record<string, unknown>;
    if (
      typeof candidate.key === 'string' &&
      candidate.key.length > 0 &&
      typeof candidate.version === 'string' &&
      candidate.version.length > 0 &&
      isValidTargetLocale(candidate.locale) &&
      typeof candidate.contentHash === 'string' &&
      candidate.contentHash.length > 0 &&
      typeof candidate.translated === 'string' &&
      candidate.translated.trim().length > 0 &&
      candidate.translated.length <= maxOutputChars &&
      typeof candidate.updatedAt === 'number' &&
      Number.isFinite(candidate.updatedAt)
    ) {
      valid.push({
        key: candidate.key,
        version: candidate.version,
        locale: candidate.locale,
        contentHash: candidate.contentHash,
        translated: candidate.translated,
        updatedAt: candidate.updatedAt,
      });
    }
  }
  return trimEntriesToStorageBudget(valid, maxEntries, maxStorageBytes);
}

export function createWhatsNewTranslationCache(options: {
  readonly storage: WhatsNewTranslationStorage;
  readonly storageKey?: string;
  readonly maxEntries?: number;
  readonly maxOutputChars?: number;
  readonly maxStorageBytes?: number;
  readonly now?: () => number;
}) {
  const storage = options.storage;
  const storageKey = options.storageKey ?? WHATS_NEW_TRANSLATION_STORAGE_KEY;
  const maxEntries = Math.max(1, options.maxEntries ?? WHATS_NEW_TRANSLATION_MAX_CACHE_ENTRIES);
  const maxOutputChars = Math.max(
    1,
    options.maxOutputChars ?? WHATS_NEW_TRANSLATION_MAX_OUTPUT_CHARS,
  );
  const maxStorageBytes = Math.max(
    1,
    options.maxStorageBytes ?? WHATS_NEW_TRANSLATION_MAX_STORAGE_BYTES,
  );
  const now = options.now ?? Date.now;

  // Map preserves insertion order: oldest at front, most recently used at back.
  const entries = new Map<string, WhatsNewTranslationCacheEntry>();
  const writtenBeforeHydration = new Set<string>();
  let hydrated = false;
  let hydrationPromise: Promise<void> | null = null;
  let persistChain: Promise<void> = Promise.resolve();

  const evictOverflow = (): string => {
    while (entries.size > maxEntries) {
      const oldestKey = entries.keys().next().value;
      if (oldestKey === undefined) break;
      entries.delete(oldestKey);
    }
    let payload = serializeCacheEntries(Array.from(entries.values()));
    while (entries.size > 0 && utf8ByteLength(payload) > maxStorageBytes) {
      const oldestKey = entries.keys().next().value;
      if (oldestKey === undefined) break;
      entries.delete(oldestKey);
      payload = serializeCacheEntries(Array.from(entries.values()));
    }
    return payload;
  };

  const persist = () => {
    const payload = evictOverflow();
    if (utf8ByteLength(payload) > maxStorageBytes) return;
    persistChain = persistChain
      .then(() => storage.setItem(storageKey, payload))
      .catch(() => undefined);
  };

  const hydrate = (): Promise<void> => {
    if (hydrated) return Promise.resolve();
    if (hydrationPromise) return hydrationPromise;
    hydrationPromise = storage
      .getItem(storageKey)
      .then(
        (raw) => {
          const loaded = parsePersistedEntries(raw, maxEntries, maxOutputChars, maxStorageBytes);
          if (loaded.length > 0) {
            // Preserve pre-hydration writes at the MRU end, with hydrated entries behind them.
            const fresh = Array.from(entries.values());
            entries.clear();
            for (const entry of loaded) {
              if (!writtenBeforeHydration.has(entry.key)) {
                entries.set(entry.key, entry);
              }
            }
            for (const entry of fresh) {
              entries.delete(entry.key);
              entries.set(entry.key, entry);
            }
            evictOverflow();
          }
        },
        () => undefined,
      )
      .finally(() => {
        hydrated = true;
        writtenBeforeHydration.clear();
      });
    return hydrationPromise;
  };

  /** Side-effect-free lookup for reactive UI rendering. */
  const peek = (key: string): string | null => entries.get(key)?.translated ?? null;

  /** LRU lookup: promotes hit to most-recently-used and persists order. */
  const get = (key: string): string | null => {
    const existing = entries.get(key);
    if (!existing) return null;
    const keys = Array.from(entries.keys());
    const alreadyMostRecent = keys[keys.length - 1] === key;
    if (!alreadyMostRecent) {
      entries.delete(key);
      entries.set(key, { ...existing, updatedAt: now() });
      persist();
    }
    return existing.translated;
  };

  const set = (entry: Omit<WhatsNewTranslationCacheEntry, 'updatedAt'>): void => {
    if (entry.translated.length > maxOutputChars) return;
    if (!hydrated) writtenBeforeHydration.add(entry.key);
    entries.delete(entry.key);
    entries.set(entry.key, { ...entry, updatedAt: now() });
    persist();
  };

  const list = (): WhatsNewTranslationCacheEntry[] => Array.from(entries.values());
  const flush = (): Promise<void> => persistChain;

  return {
    hydrate,
    peek,
    get,
    set,
    list,
    flush,
    size: () => entries.size,
  };
}

function safeCancel(mutation: WhatsNewSampleMutation | null | undefined): void {
  if (!mutation) return;
  try {
    mutation.cancel();
  } catch {
    // Silent degradation on cancellation failure.
  }
}

export interface CreateWhatsNewTranslatorDeps {
  readonly createSignal: <T>(initial: T) => WhatsNewSignal<T>;
  readonly storage: WhatsNewTranslationStorage;
  readonly beginSample?: (input: WhatsNewSampleInput) => Promise<WhatsNewSampleMutation>;
  readonly storageKey?: string;
  readonly maxCacheEntries?: number;
  readonly maxOutputChars?: number;
  readonly maxStorageBytes?: number;
  readonly timeoutMs?: number;
  readonly now?: () => number;
}

interface ActiveFlight {
  readonly id: number;
  readonly key: string;
  readonly promise: Promise<string | null>;
  cancel(): void;
}

export function createWhatsNewTranslator(deps: CreateWhatsNewTranslatorDeps) {
  const {
    createSignal,
    storage,
    beginSample,
    storageKey,
    maxCacheEntries = WHATS_NEW_TRANSLATION_MAX_CACHE_ENTRIES,
    maxOutputChars = WHATS_NEW_TRANSLATION_MAX_OUTPUT_CHARS,
    maxStorageBytes = WHATS_NEW_TRANSLATION_MAX_STORAGE_BYTES,
    timeoutMs = WHATS_NEW_TRANSLATION_TIMEOUT_MS,
    now = Date.now,
  } = deps;

  const cache = createWhatsNewTranslationCache({
    storage,
    storageKey,
    maxEntries: maxCacheEntries,
    maxOutputChars,
    maxStorageBytes,
    now,
  });

  const cacheRevision = createSignal(0);
  const translatingKey = createSignal<string | null>(null);
  const showOriginal = createSignal(false);
  const toggleKey = createSignal<string | null>(null);

  const failedKeys = new Set<string>();
  const inFlight = new Map<string, ActiveFlight>();
  let activeKey: string | null = null;
  let nextFlightId = 0;

  const bumpCache = () => {
    cacheRevision.set(cacheRevision() + 1);
  };

  const cancelOtherFlights = (keepKey: string | null) => {
    for (const [key, flight] of Array.from(inFlight.entries())) {
      if (key !== keepKey) {
        inFlight.delete(key);
        flight.cancel();
        if (translatingKey() === key) {
          translatingKey.set(null);
        }
      }
    }
  };

  const cancel = () => {
    activeKey = null;
    cancelOtherFlights(null);
  };

  const clearFailed = (version?: string): void => {
    const cleanVersion = typeof version === 'string' ? version.trim() : '';
    if (!cleanVersion) {
      failedKeys.clear();
      return;
    }
    const prefix = `${cleanVersion}::`;
    for (const key of Array.from(failedKeys)) {
      if (key.startsWith(prefix)) {
        failedKeys.delete(key);
      }
    }
  };

  const startFlight = (
    version: string,
    targetLocale: WhatsNewTargetLocale,
    contentHash: string,
    key: string,
    trimmedNotes: string,
  ): Promise<string | null> => {
    const existing = inFlight.get(key);
    if (existing) return existing.promise;

    const flightId = ++nextFlightId;
    let cancelled = false;
    let timedOut = false;
    let activeMutation: WhatsNewSampleMutation | null = null;
    let cancelledMutation = false;
    let abortResolve: (() => void) | null = null;
    let timer: ReturnType<typeof setTimeout> | null = null;

    const abortPromise = new Promise<null>((resolve) => {
      abortResolve = () => resolve(null);
    });

    const isStillCurrent = () =>
      !cancelled && !timedOut && activeKey === key && inFlight.get(key)?.id === flightId;

    const cancelOnce = (mutation: WhatsNewSampleMutation | null | undefined) => {
      if (!mutation || cancelledMutation) return;
      cancelledMutation = true;
      safeCancel(mutation);
    };

    const triggerAbort = (isTimeout: boolean) => {
      if (isTimeout) timedOut = true;
      else cancelled = true;
      if (timer !== null) {
        clearTimeout(timer);
        timer = null;
      }
      cancelOnce(activeMutation);
      activeMutation = null;
      abortResolve?.();
      abortResolve = null;
    };

    const promise = (async (): Promise<string | null> => {
      try {
        await cache.hydrate();
        if (!isStillCurrent()) return null;

        const cached = cache.get(key);
        if (cached !== null) {
          bumpCache();
          return cached;
        }

        if (failedKeys.has(key) || !beginSample) {
          return null;
        }

        translatingKey.set(key);
        if (timeoutMs > 0) {
          timer = setTimeout(() => triggerAbort(true), timeoutMs);
        }

        const samplePromise = beginSample({
          system: buildWhatsNewTranslationSystemPrompt(targetLocale),
          messages: [{ role: 'user', content: trimmedNotes }],
          thinkingLevel: 'least',
          maxTokens: WHATS_NEW_TRANSLATION_MAX_TOKENS,
        });
        // Ensure a late-resolving mutation after cancel/timeout is always cancelled cleanly.
        void samplePromise.then(
          (mutation) => {
            if (!isStillCurrent()) {
              cancelOnce(mutation);
            }
          },
          () => undefined,
        );

        const mutation = await Promise.race([samplePromise, abortPromise]);
        if (!mutation || !isStillCurrent()) {
          cancelOnce(mutation);
          if (timedOut) failedKeys.add(key);
          return null;
        }
        activeMutation = mutation;

        let streamed = '';
        let finalText: string | null = null;
        for (;;) {
          const event = await Promise.race([mutation.next(), abortPromise]);
          if (!isStillCurrent()) {
            cancelOnce(mutation);
            if (timedOut) failedKeys.add(key);
            return null;
          }
          if (!event || event.kind === 'not_dispatched') {
            failedKeys.add(key);
            return null;
          }
          if (
            event.kind === 'progress' &&
            event.value &&
            typeof event.value === 'object' &&
            'text' in event.value &&
            typeof (event.value as { text?: unknown }).text === 'string'
          ) {
            streamed += (event.value as { text: string }).text;
            continue;
          }
          if (event.kind === 'finished') {
            const output = extractSampleOutputText(event.reply);
            if (output === null) {
              failedKeys.add(key);
              return null;
            }
            finalText = output || streamed;
            break;
          }
        }

        if (!isStillCurrent()) return null;
        const sanitized = finalText
          ? sanitizeTranslatedReleaseNotes(finalText, trimmedNotes, maxOutputChars)
          : null;
        if (!sanitized) {
          failedKeys.add(key);
          return null;
        }

        cache.set({
          key,
          version: version.trim(),
          locale: targetLocale,
          contentHash,
          translated: sanitized,
        });
        bumpCache();
        return sanitized;
      } catch {
        if (!cancelled) {
          failedKeys.add(key);
        }
        return null;
      } finally {
        if (timer !== null) {
          clearTimeout(timer);
          timer = null;
        }
        activeMutation = null;
        if (inFlight.get(key)?.id === flightId) {
          inFlight.delete(key);
          if (translatingKey() === key) {
            translatingKey.set(null);
          }
        }
      }
    })();

    inFlight.set(key, {
      id: flightId,
      key,
      promise,
      cancel: () => triggerAbort(false),
    });

    return promise;
  };

  /**
   * Synchronizes on-demand translation with the currently visible What's New UI.
   * Only triggers sampling when visible, Chinese UI, non-empty non-Chinese notes,
   * and cache miss; reuses in-flight requests for the same key and cancels stale ones.
   */
  const sync = (params: WhatsNewSyncParams): Promise<string | null> => {
    if (!params.visible) {
      cancel();
      return Promise.resolve(null);
    }
    const cleanVersion = params.version.trim();
    const targetLocale = shouldTranslateWhatsNewNotes(params.notes, params.uiLocale);
    if (!cleanVersion || !targetLocale || typeof params.notes !== 'string') {
      cancel();
      return Promise.resolve(null);
    }

    const trimmedNotes = params.notes.trim();
    const { key, contentHash } = buildWhatsNewCacheKey(cleanVersion, targetLocale, trimmedNotes);

    if (activeKey !== key) {
      activeKey = key;
      cancelOtherFlights(key);
      if (toggleKey() !== key) {
        showOriginal.set(false);
        toggleKey.set(key);
      }
    }

    return startFlight(cleanVersion, targetLocale, contentHash, key, trimmedNotes);
  };

  /** Pure reactive view state for What's New card & modal rendering. */
  const resolveView = (params: WhatsNewViewParams): WhatsNewTranslationView => {
    // Subscribe to cache updates.
    cacheRevision();
    const raw = typeof params.notes === 'string' ? params.notes.trim() : '';
    const cleanVersion = params.version.trim();
    const targetLocale = shouldTranslateWhatsNewNotes(raw, params.uiLocale);
    if (!cleanVersion || !targetLocale) {
      return {
        displayNotes: raw,
        translatedNotes: null,
        isTranslated: false,
        showingOriginal: false,
        translating: false,
        targetLocale: null,
      };
    }

    const { key } = buildWhatsNewCacheKey(cleanVersion, targetLocale, raw);
    const translated = cache.peek(key);
    const showingOrig = translated !== null && toggleKey() === key && showOriginal();
    return {
      displayNotes: translated && !showingOrig ? translated : raw,
      translatedNotes: translated,
      isTranslated: translated !== null,
      showingOriginal: showingOrig,
      translating: translated === null && translatingKey() === key,
      targetLocale,
    };
  };

  const toggleOriginal = (params: WhatsNewViewParams): void => {
    const raw = typeof params.notes === 'string' ? params.notes.trim() : '';
    const cleanVersion = params.version.trim();
    const targetLocale = shouldTranslateWhatsNewNotes(raw, params.uiLocale);
    if (!cleanVersion || !targetLocale) return;
    const { key } = buildWhatsNewCacheKey(cleanVersion, targetLocale, raw);
    if (cache.peek(key) === null) return;
    if (toggleKey() !== key) {
      toggleKey.set(key);
      showOriginal.set(true);
      return;
    }
    showOriginal.set(!showOriginal());
  };

  return {
    sync,
    resolveView,
    toggleOriginal,
    clearFailed,
    cancel,
    cache,
  };
}
