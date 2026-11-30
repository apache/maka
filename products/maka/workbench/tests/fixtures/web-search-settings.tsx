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

import { mount } from 'nsh';
import type { WebSet, WebSnapshot } from '../../../../../packages/plugin-sdk/src/generated/runtime';
import type { Host } from '../../app/host';
import { currentLocale } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { createSettingsOperations } from '../../app/settingsOperations';
import { WebSearchSettings } from '../../app/WebSearchSettings';
import { createWebSearchSettings } from '../../app/webSearchSettingsState';

mount(() => {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');
  let saved: WebSnapshot = {
    settings: { enabled: true, source: 'custom', backend: { kind: 'brave' } },
    revision: 1,
    credential: { configured: false },
    presets: [
      {
        id: 'brave',
        endpoint: {
          url: 'https://search.example.invalid/',
          method: 'get',
          query: { name: 'q', location: 'query' },
          urlParameters: {},
          body: {},
          results: { list: '', url: '/url' },
        },
      },
    ],
  };
  const host = {
    hasService: async () => true,
    pendingSettings: async () => [],
    query: async () => saved,
    settingsMutation: async (endpoint: string, method: string, input: WebSet) => {
      if (endpoint !== 'web' || method !== 'save')
        throw new Error(`Unexpected ${endpoint}.${method}`);
      saved = { ...saved, revision: (saved.revision ?? 0) + 1, settings: input.settings };
      const result = { kind: 'success', value: { kind: 'updated', snapshot: saved } };
      return { reply: { receipt: { kind: 'recorded', outcome: { kind: 'returned', result } } } };
    },
  } as unknown as Host;
  const owner = createWebSearchSettings(host, createSettingsOperations(host), () => true);
  owner.activate();
  return <WebSearchSettings owner={owner} />;
});
