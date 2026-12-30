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

import { signal, type Signal } from 'nsh';
import { host as nativeHost } from 'maka/host';
import {
  formatMessage,
  negotiateLocale,
  normalizeLocaleTag,
  resolveDisplayText,
  resolveLocale,
  resolveLocalizedPresentation,
  type DisplayText,
  type LanguagePreference,
} from '../../../../packages/plugin-sdk/src/index.js';
import type en from '../locales/en.json';

export type MessageKey = keyof typeof en;

type WorkbenchTranslator = (
  locale: string,
  key: MessageKey,
  values?: Readonly<Record<string, string | number>>,
) => string;

const DEFAULT_LOCALE_ROOT = '__default__';

interface WorkbenchLocaleState {
  readonly nativeLocale: unknown;
  readonly currentLocale: Signal<string>;
  readonly observedRevisions: Map<string, number>;
  authorityRootId: string | null;
  translate: WorkbenchTranslator | null;
  nshSynced: boolean;
}

const WORKBENCH_LOCALE_KEY = Symbol.for('maka.workbench.i18n');

/**
 * Keep regional tags whose primary language matches the negotiated built-in locale
 * (e.g. en-GB -> en-GB, fr-CA -> fr-CA) so Intl preserves regional date/number
 * formatting, while remapping aliases and unsupported tags (e.g. yue-Hant-HK -> zh-HK,
 * zh-MO -> zh-HK, zh-Hant -> zh-TW, ar-SA -> en) onto their negotiated built-in tag so
 * QuickJS Intl and native CJK glyph shaping never fall back to en-US or Simplified Han.
 */
export function resolveUiLocale(raw: string): string {
  const normalized = normalizeLocaleTag(raw);
  const builtin = negotiateLocale(raw);
  if (!normalized) return builtin;
  if (builtin.startsWith('zh-')) {
    const lower = normalized.toLowerCase();
    const builtinLower = builtin.toLowerCase();
    return lower === builtinLower || lower.startsWith(`${builtinLower}-`) ? normalized : builtin;
  }
  const rawLang = normalized.split('-')[0];
  const builtinLang = builtin.split('-')[0];
  return rawLang === builtinLang ? normalized : builtin;
}

let localeLoader: ((locale: string) => Promise<void>) | null = null;
const localeApplyGenerations = new Map<string, number>();

/** Web hosts load locale catalogs on demand; native hosts keep the synchronous path. */
export function registerWorkbenchLocaleLoader(loader: ((locale: string) => Promise<void>) | null) {
  localeLoader = loader;
}

const globals = globalThis as Record<symbol, WorkbenchLocaleState | undefined>;
const state: WorkbenchLocaleState =
  globals[WORKBENCH_LOCALE_KEY] ??
  (globals[WORKBENCH_LOCALE_KEY] = {
    nativeLocale: nativeHost.systemLocale,
    currentLocale: signal(resolveUiLocale(resolveLocale('auto', nativeHost.systemLocale))),
    observedRevisions: new Map<string, number>(),
    authorityRootId: null,
    translate: null,
    nshSynced: false,
  });

export const currentLocale = state.currentLocale;

// NSH follows the negotiated catalog language, which falls back to English for Arabic and Hebrew.
export function isRtlLayout() {
  const tag = nativeHost.systemLocale;
  const script = tag
    .split('-')
    .slice(1)
    .find((part) => part.length === 4);
  return script
    ? /^(Arab|Hebr|Thaa|Syrc|Nkoo|Adlm|Rohg)$/i.test(script)
    : /^(ar|he|iw|fa|ur|ps|sd|ug|yi|dv|ckb|syr|ks)(-|$)/i.test(tag);
}

export function setLocaleAuthorityRoot(rootId: string | null): void {
  const next = typeof rootId === 'string' && rootId.length > 0 ? rootId : null;
  if (next === state.authorityRootId) return;
  state.authorityRootId = next;
}

export function localeAuthorityRoot(): string | null {
  return state.authorityRootId;
}

/** Register the single window-owned catalog and NSH locale sync (idempotent). */
export function registerWorkbenchLocaleRuntime(
  translate: WorkbenchTranslator,
  bindNshSync?: () => void,
) {
  state.translate = translate;
  if (!state.nshSynced && bindNshSync) {
    state.nshSynced = true;
    bindNshSync();
  }
}

/** Host preferences are the authority; an older startup read cannot undo a saved change. */
export function applyLanguagePreference(
  preference: LanguagePreference,
  revision: number,
  resolvedLanguage?: string,
  rootId?: string | null,
): Promise<void> {
  const authorityRoot = typeof rootId === 'string' && rootId.length > 0 ? rootId : null;
  const key = authorityRoot ?? DEFAULT_LOCALE_ROOT;
  const previous = state.observedRevisions.get(key) ?? -1;
  if (revision < previous) return Promise.resolve();
  state.observedRevisions.set(key, revision);
  let target: string;
  if (preference !== 'auto') {
    target = resolveUiLocale(resolveLocale(preference, state.nativeLocale));
  } else {
    const local = resolveUiLocale(resolveLocale('auto', state.nativeLocale));
    target =
      resolvedLanguage && negotiateLocale(local) !== negotiateLocale(resolvedLanguage)
        ? resolveUiLocale(resolvedLanguage)
        : local;
  }
  if (!localeLoader) {
    currentLocale.set(target);
    return Promise.resolve();
  }
  const generation = (localeApplyGenerations.get(key) ?? 0) + 1;
  localeApplyGenerations.set(key, generation);
  return localeLoader(target)
    .then(() => {
      if (localeApplyGenerations.get(key) !== generation) return;
      if (authorityRoot && state.authorityRootId && state.authorityRootId !== authorityRoot) return;
      currentLocale.set(target);
    })
    .catch((reason: unknown) => {
      console.error(`Could not load locale catalog ${target}:`, reason);
    });
}

/**
 * Render selects one immutable catalog and formats ICU placeholders/plurals for the active locale.
 * Numeric values and `#` are locale-formatted automatically; pass identifiers, line numbers, or dimensions as `string`.
 */
export function tr(key: MessageKey, values?: Readonly<Record<string, string | number>>): string {
  const locale = currentLocale();
  if (state.translate) {
    return state.translate(locale, key, values);
  }
  return formatMessage(key, locale, values);
}

/** Keep English and Chinese search terms available in every interface language. */
export function searchLabels(key: MessageKey): string[] {
  return [
    ...new Set(
      ['en', 'zh-CN', currentLocale()].map((locale) => state.translate?.(locale, key) ?? key),
    ),
  ];
}

/** Preserve the built-in alias at index zero. */
export function localizedKeywords(base: readonly string[], key: MessageKey): string[] {
  const extra = searchLabels(key)
    .flatMap((label) => label.split(','))
    .map((item) => item.trim())
    .filter(Boolean);
  return [...new Set([...base, ...extra])];
}

/** A plugin's name and description in the interface's language, as its manifest translates them. */
export function localizedPresentation<T extends { displayName: string; description: string }>(
  presentation: T & { localizations?: { [locale: string]: T | undefined } },
): T {
  return resolveLocalizedPresentation(presentation, currentLocale());
}

/** Honor authored DisplayText translations; opaque custom titles keep their fallback. */
export function displayText(text: DisplayText): string {
  return resolveDisplayText(text, currentLocale());
}
