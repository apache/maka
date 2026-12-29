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

import en from '../../workbench/locales/en.json' with { type: 'json' };
import zhCN from '../../workbench/locales/zh-CN.json' with { type: 'json' };
import { SUPPORTED_LOCALES, negotiateLocale } from '../../../../packages/plugin-sdk/src/i18n.ts';

type LocaleCatalog = Record<string, string>;

const LOADERS: Readonly<Record<string, () => Promise<{ default: LocaleCatalog }>>> = {
  de: () => import('../../workbench/locales/de.json', { with: { type: 'json' } }),
  es: () => import('../../workbench/locales/es.json', { with: { type: 'json' } }),
  fr: () => import('../../workbench/locales/fr.json', { with: { type: 'json' } }),
  it: () => import('../../workbench/locales/it.json', { with: { type: 'json' } }),
  ja: () => import('../../workbench/locales/ja.json', { with: { type: 'json' } }),
  ko: () => import('../../workbench/locales/ko.json', { with: { type: 'json' } }),
  'pt-BR': () => import('../../workbench/locales/pt-BR.json', { with: { type: 'json' } }),
  ru: () => import('../../workbench/locales/ru.json', { with: { type: 'json' } }),
  'zh-HK': () => import('../../workbench/locales/zh-HK.json', { with: { type: 'json' } }),
  'zh-TW': () => import('../../workbench/locales/zh-TW.json', { with: { type: 'json' } }),
};

// Simplified Chinese stays bundled because synchronous search labels include it.
const catalogs: Record<string, LocaleCatalog> = { en, 'zh-CN': zhCN };
const inflight = new Map<string, Promise<void>>();

function loadTag(tag: string): Promise<void> {
  if (catalogs[tag]) return Promise.resolve();
  const loader = LOADERS[tag];
  if (!loader) return Promise.resolve();
  const existing = inflight.get(tag);
  if (existing) return existing;
  const pending = loader()
    .then((module) => {
      catalogs[tag] = module.default;
    })
    .finally(() => {
      inflight.delete(tag);
    });
  inflight.set(tag, pending);
  return pending;
}

/** Load the requested catalog and every locale its overlay falls back to. */
export async function loadWorkbenchLocale(tag: string): Promise<void> {
  const canonical = negotiateLocale(tag);
  const fallbacks =
    SUPPORTED_LOCALES.find((entry) => entry.tag === canonical)?.fallbacks.filter(
      (fallback) => fallback !== 'en',
    ) ?? [];
  await Promise.all([loadTag(canonical), ...fallbacks.map((fallback) => loadTag(fallback))]);
}

/** Browser drop-in replacement for native `maka/host` `workbenchLocales`. */
export const workbenchLocales = {
  read(tag: string): string | null {
    const catalog = catalogs[tag];
    return catalog ? JSON.stringify(catalog) : null;
  },
  load: loadWorkbenchLocale,
};
