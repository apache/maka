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

import type { JSX } from 'nsh';
import type { UiModule, UiViewProps } from '../../../../packages/plugin-sdk/src/workbench.js';
import type { SettingsPageInput } from '../../../../packages/plugin-sdk/src/workbench-views.js';
import { createTelegramTranslator } from './i18n';
import { TelegramSettings, telegramSettingsSearch } from './Settings';
import { createTelegramSettingsStore } from './state';

export const activate: UiModule<JSX.Element>['activate'] = (context) => {
  const settings = context.services.settings?.[0];
  const telegram = context.services.telegram?.[0];
  const t = createTelegramTranslator(() => context.locale());
  const store = createTelegramSettingsStore(settings, telegram, context.application);

  return {
    exports: {
      settings: {
        kind: 'settings',
        search: () => telegramSettingsSearch(t),
        render: ({ input }: UiViewProps<JSX.Element>) => (
          <TelegramSettings
            input={input as SettingsPageInput<JSX.Element> | undefined}
            store={store}
            t={t}
          />
        ),
      },
    },
    dispose() {
      store.dispose();
    },
  };
};
