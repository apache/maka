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

import {
  formatMessage,
  negotiateLocale,
  SUPPORTED_LOCALES,
  type SupportedLocaleTag,
} from '../../../../../packages/plugin-sdk/src/i18n.ts';
import de from '../../locales/de.json' with { type: 'json' };
import en from '../../locales/en.json' with { type: 'json' };
import es from '../../locales/es.json' with { type: 'json' };
import fr from '../../locales/fr.json' with { type: 'json' };
import it from '../../locales/it.json' with { type: 'json' };
import ja from '../../locales/ja.json' with { type: 'json' };
import ko from '../../locales/ko.json' with { type: 'json' };
import ptBR from '../../locales/pt-BR.json' with { type: 'json' };
import ru from '../../locales/ru.json' with { type: 'json' };
import zhCN from '../../locales/zh-CN.json' with { type: 'json' };
import zhHK from '../../locales/zh-HK.json' with { type: 'json' };
import zhTW from '../../locales/zh-TW.json' with { type: 'json' };

export type Locale = SupportedLocaleTag;
export { SUPPORTED_LOCALES };

type Catalog = Readonly<Record<string, string>>;

const CATALOGS: Readonly<Record<Locale, Catalog>> = {
  en,
  'zh-CN': zhCN,
  'zh-TW': zhTW,
  'zh-HK': zhHK,
  ja,
  ko,
  es,
  fr,
  de,
  'pt-BR': ptBR,
  ru,
  it,
};

const FALLBACKS: Readonly<Record<Locale, readonly Locale[]>> = Object.fromEntries(
  SUPPORTED_LOCALES.map((entry) => [entry.tag, entry.fallbacks]),
) as Readonly<Record<Locale, readonly Locale[]>>;

export function detectLocale(): Locale {
  if (typeof localStorage !== 'undefined') {
    const saved = localStorage.getItem('maka.web.locale');
    if (saved) return negotiateLocale(saved);
  }
  if (typeof navigator !== 'undefined') {
    const preferred =
      Array.isArray(navigator.languages) && navigator.languages.length > 0
        ? navigator.languages
        : navigator.language
          ? [navigator.language]
          : [];
    for (const candidate of preferred) {
      const matched = negotiateLocale(candidate);
      if (matched !== 'en' || candidate.toLowerCase().startsWith('en')) {
        return matched;
      }
    }
  }
  return 'en';
}

export function translate(
  locale: Locale,
  key: string,
  params?: Record<string, string | number>,
): string {
  const chain: Locale[] = [locale, ...(FALLBACKS[locale] ?? [])];
  let template: string | undefined;
  for (const tag of chain) {
    const hit = CATALOGS[tag]?.[key];
    if (hit !== undefined) {
      template = hit;
      break;
    }
  }
  return formatMessage(template ?? key, locale, params);
}
