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

import de from '../../workbench/locales/de.json' with { type: 'json' };
import en from '../../workbench/locales/en.json' with { type: 'json' };
import es from '../../workbench/locales/es.json' with { type: 'json' };
import fr from '../../workbench/locales/fr.json' with { type: 'json' };
import it from '../../workbench/locales/it.json' with { type: 'json' };
import ja from '../../workbench/locales/ja.json' with { type: 'json' };
import ko from '../../workbench/locales/ko.json' with { type: 'json' };
import ptBR from '../../workbench/locales/pt-BR.json' with { type: 'json' };
import ru from '../../workbench/locales/ru.json' with { type: 'json' };
import zhCN from '../../workbench/locales/zh-CN.json' with { type: 'json' };
import zhHK from '../../workbench/locales/zh-HK.json' with { type: 'json' };
import zhTW from '../../workbench/locales/zh-TW.json' with { type: 'json' };

const CATALOGS: Readonly<Record<string, Record<string, string>>> = {
  en,
  de,
  es,
  fr,
  it,
  ja,
  ko,
  'pt-BR': ptBR,
  ru,
  'zh-CN': zhCN,
  'zh-HK': zhHK,
  'zh-TW': zhTW,
};

/** Browser drop-in replacement for native `maka/host` `workbenchLocales`. */
export const workbenchLocales = {
  read(tag: string): string | null {
    const catalog = CATALOGS[tag];
    return catalog ? JSON.stringify(catalog) : null;
  },
};
