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
import type { UiEmbeddedViewProps, UiModule } from '../../../packages/plugin-sdk/src/workbench.js';
import {
  quickToolView,
  type QuickToolInput,
} from '../../../packages/plugin-sdk/src/workbench-views.js';
import { DictationSettings } from '../../../products/maka/workbench/app/DictationSettings';
import { supportsDictation } from '../../../products/maka/workbench/app/dictationPreferences';
import { localizedKeywords, tr } from '../../../products/maka/workbench/app/locale';

function Tool({ input }: UiEmbeddedViewProps<QuickToolInput, JSX.Element>) {
  input.attach({
    dictation: true,
    entries: () => [
      {
        id: 'start',
        title: tr('Start dictation'),
        icon: 'mic',
        keywords: localizedKeywords(
          ['dictate', 'dictation', 'voice'],
          'launcher.keywords.dictation',
        ),
        run: input.startDictation,
      },
    ],
    items: () => [],
  });
  return null;
}

function Preferences() {
  return <DictationSettings />;
}

export const activate: UiModule<JSX.Element>['activate'] = () => {
  const supported = supportsDictation();
  return {
    exports: {
      tool: {
        kind: 'view',
        contract: quickToolView.id,
        render: (props: UiEmbeddedViewProps<QuickToolInput, JSX.Element>) =>
          supported ? <Tool {...props} /> : null,
      },
      preferences: { kind: 'settings', render: () => (supported ? <Preferences /> : null) },
    },
  };
};
