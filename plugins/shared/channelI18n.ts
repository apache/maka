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
  type SupportedLocaleTag,
} from '../../packages/plugin-sdk/src/index.js';

export interface ChannelTranslator<K extends string> {
  (key: K, params?: Record<string, string | number>): string;
  keywords(key: K): string[];
}

export type ChannelLocaleCatalogs<K extends string> = {
  en: Record<K, string>;
} & Partial<Record<SupportedLocaleTag, Partial<Record<K, string>>>>;

export function createChannelTranslator<K extends string>(
  catalogs: ChannelLocaleCatalogs<K>,
  getLocale: () => string,
): ChannelTranslator<K> {
  const catalog = createI18n<K>(catalogs);

  const fn = ((key: K, params?: Record<string, string | number>): string => {
    const tag = resolveLocale(getLocale(), undefined);
    return catalog.t(tag, key, params);
  }) as ChannelTranslator<K>;

  fn.keywords = (key: K): string[] => {
    const set = new Set<string>();
    for (const locale of SUPPORTED_LOCALES) {
      set.add(catalog.t(locale.tag, key));
    }
    return [...set];
  };

  return fn;
}
