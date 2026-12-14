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
import type { UiModule } from '../../../../packages/plugin-sdk/src/workbench.js';
import { createWechatTranslator } from './i18n';
import { WechatSettings, wechatSettingsSearch } from './Settings';
import { createWechatSettingsStore } from './state';

export const activate: UiModule<JSX.Element>['activate'] = (context) => {
  const settings = context.services.settings?.[0];
  const wechat = context.services.wechat?.[0];
  const t = createWechatTranslator(() => context.locale());
  const store = createWechatSettingsStore(settings, wechat);

  return {
    exports: {
      settings: {
        kind: 'settings',
        search: () => wechatSettingsSearch(t),
        render: () => <WechatSettings store={store} t={t} />,
      },
    },
    dispose() {
      store.dispose();
    },
  };
};
