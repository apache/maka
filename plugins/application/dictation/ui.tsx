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

import { cleanup, signal, type JSX } from 'nsh';
import type {
  UiEmbeddedViewProps,
  UiModule,
  UiViewProps,
} from '../../../packages/plugin-sdk/src/workbench.js';
import {
  quickToolView,
  type QuickToolInput,
  type SettingsPageInput,
} from '../../../packages/plugin-sdk/src/workbench-views.js';
import { ConnectionSettings } from '../../../products/maka/workbench/app/ConnectionSettings';
import {
  createDictationDraft,
  DictationSettings,
} from '../../../products/maka/workbench/app/DictationSettings';
import {
  dictationPreferences as preferences,
  supportsDictation,
} from '../../../products/maka/workbench/app/dictationPreferences';
import { createHost, uiHost } from '../../../products/maka/workbench/app/host';
import { localizedKeywords, tr } from '../../../products/maka/workbench/app/locale';
import { createModelSettings } from '../../../products/maka/workbench/app/settings';
import { createSettingsOperations } from '../../../products/maka/workbench/app/settingsOperations';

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

function Preferences(props: UiViewProps<JSX.Element>) {
  const input = props.input as SettingsPageInput | undefined;
  const draft = createDictationDraft();
  const adding = signal(false);
  const host = createHost(uiHost);
  const operations = createSettingsOperations(host);
  const finishAdding = () => {
    adding.set(false);
    form.deactivate();
    void preferences.refresh().catch((reason) => preferences.error.set(String(reason)));
  };
  const form = createModelSettings(host, operations, adding, undefined, undefined, (id) => {
    finishAdding();
    void preferences.selectConnection(id);
  });

  const openAddConnection = async () => {
    adding.set(false);
    form.reset();
    adding.set(true);
    await form.loadConnections();
    if (!adding() || form.revision() === null) return;
    form.newConnection();
  };

  const parent = input?.settings;
  if (parent) {
    cleanup(
      parent.attach({
        title: () => (adding() ? tr('Add connection') : tr('Dictation')),
        nested: () => adding(),
        navigation: () =>
          adding() ? form.navigation() : draft.confirm.asking() ? 'discard' : 'dictation',
        busy: () => operations.navigationBusy() || preferences.busy(),
        leave: (next) => {
          if (adding()) {
            form.leave(() => {
              finishAdding();
              next();
            });
            return;
          }
          draft.confirm.leave(next);
        },
        back: () => {
          if (adding()) {
            if (
              form.discardTarget() ||
              form.confirmation() ||
              form.page() === 'connection' ||
              form.page() === 'advanced' ||
              form.page() === 'model'
            ) {
              return form.back();
            }
            form.leave(finishAdding);
            return false;
          }
          return !draft.confirm.back();
        },
      }),
    );
  }

  cleanup(() => {
    draft.confirm.clear();
    form.deactivate();
  });

  return (
    <If
      when={adding()}
      else={<DictationSettings draft={draft} addConnection={() => void openAddConnection()} />}
    >
      <ConnectionSettings owner={form} />
    </If>
  );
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
      preferences: {
        kind: 'settings',
        render: (props: UiViewProps<JSX.Element>) =>
          supported ? <Preferences {...props} /> : null,
      },
    },
  };
};
