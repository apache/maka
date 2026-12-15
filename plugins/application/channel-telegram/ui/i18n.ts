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
  SUPPORTED_LOCALES,
  createI18n,
  resolveLocale,
} from '../../../../packages/plugin-sdk/src/index.js';
import de from '../locales/de.json';
import en from '../locales/en.json';
import es from '../locales/es.json';
import fr from '../locales/fr.json';
import it from '../locales/it.json';
import ja from '../locales/ja.json';
import ko from '../locales/ko.json';
import ptBR from '../locales/pt-BR.json';
import ru from '../locales/ru.json';
import zhCN from '../locales/zh-CN.json';
import zhHK from '../locales/zh-HK.json';
import zhTW from '../locales/zh-TW.json';

export type TelegramMessageKey = keyof typeof en;

const catalog = createI18n<TelegramMessageKey>({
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
});

export interface TelegramTranslator {
  (key: TelegramMessageKey, params?: Record<string, string | number>): string;
  keywords(key: TelegramMessageKey): string[];
}

export function createTelegramTranslator(getLocale: () => string): TelegramTranslator {
  const fn = ((key: TelegramMessageKey, params?: Record<string, string | number>): string => {
    const tag = resolveLocale(getLocale());
    return catalog.t(tag, key, params);
  }) as TelegramTranslator;

  fn.keywords = (key: TelegramMessageKey): string[] => {
    const set = new Set<string>();
    for (const locale of SUPPORTED_LOCALES) {
      set.add(catalog.t(locale.tag, key));
    }
    return [...set];
  };

  return fn;
}
