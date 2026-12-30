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

import { effect } from 'nsh';
import { setLocale as setNshLocale } from 'nsh/i18n';
import { workbenchLocales } from 'maka/host';
import {
  SUPPORTED_LOCALES,
  createI18n,
  negotiateLocale,
  type LocaleCatalogBundle,
  type PartialLocaleMessages,
  type SupportedLocaleTag,
} from '../../../../packages/plugin-sdk/src/index.js';
import en from '../locales/en.json' with { type: 'json' };
import {
  currentLocale,
  registerWorkbenchLocaleLoader,
  registerWorkbenchLocaleRuntime,
  type MessageKey,
} from './locale';

const NON_ENGLISH_LOCALES: readonly Exclude<SupportedLocaleTag, 'en'>[] = SUPPORTED_LOCALES.map(
  (entry) => entry.tag,
).filter((tag): tag is Exclude<SupportedLocaleTag, 'en'> => tag !== 'en');

type AsyncWorkbenchLocales = typeof workbenchLocales & {
  load?: (tag: string) => Promise<void>;
};

const hostLocales = workbenchLocales as AsyncWorkbenchLocales;

function createLazyBundle(): LocaleCatalogBundle<MessageKey> {
  const loaded = new Map<string, PartialLocaleMessages<MessageKey> | undefined>();
  const bundle: Record<string, unknown> = { en };
  for (const tag of NON_ENGLISH_LOCALES) {
    Object.defineProperty(bundle, tag, {
      enumerable: true,
      get(): PartialLocaleMessages<MessageKey> | undefined {
        if (loaded.has(tag)) return loaded.get(tag);
        const raw = typeof hostLocales?.read === 'function' ? hostLocales.read(tag) : null;
        if (!raw) return undefined;
        const parsed = JSON.parse(raw) as PartialLocaleMessages<MessageKey>;
        loaded.set(tag, parsed);
        return parsed;
      },
    });
  }
  return bundle as LocaleCatalogBundle<MessageKey>;
}

const catalog = createI18n<MessageKey>(createLazyBundle());

function localeCatalogsLoaded(locale: string): boolean {
  if (typeof hostLocales?.read !== 'function') return false;
  const canonical = negotiateLocale(locale);
  const fallbacks = SUPPORTED_LOCALES.find((entry) => entry.tag === canonical)?.fallbacks ?? [];
  return [canonical, ...fallbacks].every((tag) => hostLocales.read(tag) !== null);
}

/** Load a locale chunk and drop any earlier English-only cache for it. */
export async function reloadWorkbenchLocale(locale: string): Promise<void> {
  if (typeof hostLocales?.load !== 'function') return;
  if (localeCatalogsLoaded(locale)) return;
  await hostLocales.load(locale);
  catalog.invalidate();
}

/** Change the UI locale, loading an on-demand catalog before publishing it. */
export function setWorkbenchLocale(locale: string): void {
  if (typeof hostLocales?.load !== 'function' || localeCatalogsLoaded(locale)) {
    currentLocale.set(locale);
    return;
  }
  void reloadWorkbenchLocale(locale)
    .then(() => currentLocale.set(locale))
    .catch((reason: unknown) => {
      console.error(`Could not load locale catalog ${locale}:`, reason);
    });
}

/**
 * Install the single window-owned workbench translation catalog and bind NSH's
 * native locale (Intl, system menus, and CoreText/DirectWrite/Pango CJK glyph
 * shaping) to currentLocale. Call once from each standalone QuickJS window entry
 * point (never from dynamically imported plugin UI bundles).
 */
export function installWorkbenchLocaleCatalog() {
  registerWorkbenchLocaleLoader(
    typeof hostLocales?.load === 'function' ? reloadWorkbenchLocale : null,
  );
  registerWorkbenchLocaleRuntime(catalog.t, () => {
    let lastSynced: string | null = null;
    const sync = (locale: string) => {
      if (locale === lastSynced) return;
      lastSynced = locale;
      setNshLocale(locale);
    };
    sync(currentLocale());
    effect(() => {
      sync(currentLocale());
    });
  });
}
