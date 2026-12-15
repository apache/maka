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

import type { SettingsSearchItem } from '../../../../packages/plugin-sdk/src/workbench.js';
import { searchLabels, tr } from '../../../../products/maka/workbench/app/locale';
import { SettingsAnchor } from '../../../../products/maka/workbench/app/SettingsAnchor';
import {
  SettingsBody,
  SettingsProblem,
  SettingsSection,
  SettingsSwitch,
} from '../../../../products/maka/workbench/app/SettingsPage';
import { errorText, renderText } from '../../../../products/maka/workbench/app/text';
import type { QuickQaStore } from './store';

export function quickQaSettingsSearch(): readonly SettingsSearchItem[] {
  return [
    {
      id: 'sync-questions',
      title: tr('Save new quick questions to conversations'),
      keywords: [
        ...searchLabels('Save new quick questions to conversations'),
        'quick qa',
        'quick question',
        '快问快答',
      ],
    },
  ];
}

export function QuickQaSettings(props: { store: QuickQaStore }) {
  const { store } = props;
  return (
    <SettingsBody>
      <SettingsSection>
        <SettingsAnchor id="sync-questions">
          <SettingsSwitch
            label={tr('Save new quick questions to conversations')}
            description={tr(
              'Applies to new quick questions. You can add an earlier one from its actions menu.',
            )}
            checked={store.syncQuestions()}
            onPress={() => store.setSyncQuestions(!store.syncQuestions())}
          />
        </SettingsAnchor>
      </SettingsSection>
      <If when={store.syncFailure() !== null}>
        <SettingsProblem
          message={renderText(
            errorText(store.syncFailure(), 'Could not load or save quick tool settings.'),
          )}
        />
      </If>
    </SettingsBody>
  );
}
